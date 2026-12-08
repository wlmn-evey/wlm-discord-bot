import React, { useEffect, useState } from 'react';
import {
  ClockIcon,
  ExclamationTriangleIcon,
  NoSymbolIcon,
  UserMinusIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useToast } from '../../context/ToastContext';
import ConfirmDialog from '../ConfirmDialog';

const TEMP_BAN_OPTIONS = [
  { label: 'Permanent Ban', minutes: '' },
  { label: 'Temporary: 1 Day', minutes: '1440' },
  { label: 'Temporary: 3 Days', minutes: '4320' },
  { label: 'Temporary: 7 Days', minutes: '10080' },
  { label: 'Temporary: 14 Days', minutes: '20160' },
  { label: 'Temporary: 30 Days', minutes: '43200' },
];

function formatMinutesDuration(minutesRaw) {
  const mins = Number(minutesRaw);
  if (!Number.isFinite(mins) || mins <= 0) return '';
  if (mins % 1440 === 0) {
    const days = mins / 1440;
    return `${days} ${days === 1 ? 'day' : 'days'}`;
  }
  if (mins % 60 === 0) {
    const hours = mins / 60;
    return `${hours} ${hours === 1 ? 'hour' : 'hours'}`;
  }
  return `${mins.toLocaleString()} ${mins === 1 ? 'minute' : 'minutes'}`;
}

const TIMEOUT_PRESETS = [
  { label: '10 min', minutes: 10 },
  { label: '1 hour', minutes: 60 },
  { label: '6 hours', minutes: 360 },
  { label: '1 day', minutes: 1440 },
  { label: '7 days', minutes: 10080 },
];

const PURGE_OPTIONS = [
  { label: 'Keep Messages', seconds: 0 },
  { label: 'Last 1 Hour', seconds: 3600 },
  { label: 'Last 6 Hours', seconds: 21600 },
  { label: 'Last 24 Hours', seconds: 86400 },
  { label: 'Last 3 Days', seconds: 259200 },
  { label: 'Last 7 Days', seconds: 604800 },
];

export function DossierModerationTab({ dossier, userId, displayName, isTimedOut, onSuccess }) {
  const toast = useToast();
  const perms = dossier.actor_permissions || {};
  const isBanned = Boolean(dossier.ban_info?.banned);

  const [busy, setBusy] = useState(false);

  // Warn form
  const [severity, setSeverity] = useState('yellow');
  const [warnReason, setWarnReason] = useState('');
  const [warnDm, setWarnDm] = useState(true);

  // Timeout form
  const [durationMinutes, setDurationMinutes] = useState('60');
  const [timeoutReason, setTimeoutReason] = useState('');
  const [timeoutDm, setTimeoutDm] = useState(true);

  // Kick form
  const [kickReason, setKickReason] = useState('');
  const [kickDm, setKickDm] = useState(true);
  const [confirmKick, setConfirmKick] = useState(false);

  // Ban / Softban form
  const [banReason, setBanReason] = useState('');
  const [banPurgeSecs, setBanPurgeSecs] = useState(0);
  const [softban, setSoftban] = useState(false);
  const [tempBanMinutes, setTempBanMinutes] = useState('');
  const [banDm, setBanDm] = useState(true);
  const [confirmBan, setConfirmBan] = useState(false);

  // Reason templates
  const [templates, setTemplates] = useState([]);

  useEffect(() => {
    let cancelled = false;
    apiFetch('/api/moderation/templates')
      .then((res) => {
        if (!cancelled) setTemplates(res.templates || []);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  const isTemplateAvailable = (tpl) => {
    if (!tpl) return false;
    if (tpl.action === 'warn_yellow' || tpl.action === 'warn_red') return true;
    if (tpl.action === 'timeout') return Boolean(dossier.in_guild && perms.can_timeout);
    if (tpl.action === 'kick') return Boolean(dossier.in_guild && perms.can_kick);
    if (tpl.action === 'ban' || tpl.action === 'tempban') return Boolean(!isBanned && perms.can_ban);
    return false;
  };

  const availableTemplates = templates.filter(isTemplateAvailable);

  const applyTemplate = (tplId) => {
    const tpl = availableTemplates.find((t) => String(t.id) === String(tplId));
    if (!tpl) return;
    if (tpl.action === 'warn_yellow' || tpl.action === 'warn_red') {
      setSeverity(tpl.action === 'warn_red' ? 'red' : 'yellow');
      setWarnReason(tpl.reason);
    } else if (tpl.action === 'timeout') {
      setTimeoutReason(tpl.reason);
      if (tpl.default_duration_minutes) setDurationMinutes(String(tpl.default_duration_minutes));
    } else if (tpl.action === 'kick') {
      setKickReason(tpl.reason);
    } else if (tpl.action === 'ban' || tpl.action === 'tempban') {
      setBanReason(tpl.reason);
      setSoftban(false);
      setTempBanMinutes(
        tpl.action === 'tempban' && tpl.default_duration_minutes
          ? String(tpl.default_duration_minutes)
          : ''
      );
    }
    toast.info(`Applied template "${tpl.name}".`);
  };

  const isCustomTempBan =
    Boolean(tempBanMinutes) && !TEMP_BAN_OPTIONS.some((opt) => opt.minutes === tempBanMinutes);
  const tempBanDurationText = formatMinutesDuration(tempBanMinutes);

  // Unban form
  const [unbanReason, setUnbanReason] = useState('');
  const [confirmUnban, setConfirmUnban] = useState(false);

  const submitWarn = async (e) => {
    e.preventDefault();
    if (!warnReason.trim()) return;
    try {
      setBusy(true);
      const res = await apiFetch('/api/warnings', {
        method: 'POST',
        body: JSON.stringify({
          user_id: userId,
          severity,
          reason: warnReason.trim(),
          dm_user: warnDm,
        }),
      });
      toast.success(
        `Issued ${severity === 'red' ? 'Red' : 'Yellow'} warning to ${displayName} (${res.dm_sent ? 'DM sent' : 'no DM sent'}).`
      );
      setWarnReason('');
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const submitTimeout = async (e) => {
    e.preventDefault();
    if (!timeoutReason.trim()) return;
    try {
      setBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(userId)}/timeout`, {
        method: 'POST',
        body: JSON.stringify({
          duration_minutes: Number(durationMinutes),
          reason: timeoutReason.trim(),
          dm_user: timeoutDm,
        }),
      });
      toast.success(`Timed out ${displayName} (${res.dm_sent ? 'DM sent' : 'no DM sent'}).`);
      setTimeoutReason('');
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const handleLiftTimeout = async () => {
    try {
      setBusy(true);
      await apiFetch(`/api/members/${encodeURIComponent(userId)}/timeout`, {
        method: 'DELETE',
        body: JSON.stringify({ reason: timeoutReason.trim() || undefined }),
      });
      toast.success(`Lifted timeout for ${displayName}.`);
      setTimeoutReason('');
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const executeKick = async () => {
    try {
      setBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(userId)}/kick`, {
        method: 'POST',
        body: JSON.stringify({
          reason: kickReason.trim(),
          dm_user: kickDm,
        }),
      });
      toast.success(`Kicked ${displayName} (${res.dm_sent ? 'DM sent' : 'no DM sent'}).`);
      setKickReason('');
      setConfirmKick(false);
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const executeBan = async () => {
    try {
      setBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(userId)}/ban`, {
        method: 'POST',
        body: JSON.stringify({
          reason: banReason.trim(),
          delete_message_seconds: Number(banPurgeSecs),
          softban,
          duration_minutes: !softban && tempBanMinutes ? Number(tempBanMinutes) : null,
          dm_user: banDm,
        }),
      });
      if (res.softban && res.unban_failed) {
        toast.warning(`Banned ${displayName}, but the automatic softban unban failed. Please unban manually.`);
      } else if (res.softban) {
        toast.success(`Softbanned ${displayName}${res.dm_sent ? ' (DM sent)' : ''}.`);
      } else if (res.temp_ban_expires_at) {
        toast.success(`Temporarily banned ${displayName}${res.dm_sent ? ' (DM sent)' : ''}.`);
      } else if (res.temp_ban_warning) {
        toast.warning(res.temp_ban_warning);
      } else {
        toast.success(`Banned ${displayName}${res.dm_sent ? ' (DM sent)' : ''}.`);
      }
      setBanReason('');
      setTempBanMinutes('');
      setConfirmBan(false);
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const executeUnban = async () => {
    try {
      setBusy(true);
      await apiFetch(`/api/members/${encodeURIComponent(userId)}/ban`, {
        method: 'DELETE',
        body: JSON.stringify({ reason: unbanReason.trim() || undefined }),
      });
      toast.success(`Unbanned ${displayName}.`);
      setUnbanReason('');
      setConfirmUnban(false);
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="space-y-5">
      {dossier.escalation &&
        (dossier.escalation.content?.score > 0 || dossier.escalation.conduct?.score > 0) && (
          <div className="rounded-xl bg-ochre-bg border border-ochre-border p-3.5 text-xs space-y-1.5">
            <p className="font-display font-semibold text-ochre-ink">Advisory Escalation Score</p>
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-2 text-ink">
              <div>
                Content (90d):{' '}
                <strong className="font-mono tabular-nums">{dossier.escalation.content.score}</strong> (
                <span className="font-mono tabular-nums">
                  {dossier.escalation.content.infraction_count}
                </span>{' '}
                cases)
                {dossier.escalation.content.matched_tier && (
                  <span className="block text-ochre-ink mt-0.5">
                    Suggested: {dossier.escalation.content.matched_tier.label} (
                    {dossier.escalation.content.matched_tier.recommended_action})
                  </span>
                )}
              </div>
              <div>
                Conduct (180d):{' '}
                <strong className="font-mono tabular-nums">{dossier.escalation.conduct.score}</strong> (
                <span className="font-mono tabular-nums">
                  {dossier.escalation.conduct.infraction_count}
                </span>{' '}
                cases)
                {dossier.escalation.conduct.matched_tier && (
                  <span className="block text-ochre-ink mt-0.5">
                    Suggested: {dossier.escalation.conduct.matched_tier.label} (
                    {dossier.escalation.conduct.matched_tier.recommended_action})
                  </span>
                )}
              </div>
            </div>
          </div>
        )}
      {availableTemplates.length > 0 && (
        <div className="rounded-xl bg-inset/60 border border-line p-3 flex items-center gap-2.5">
          <label htmlFor="dossier-template-fill" className="text-xs font-medium text-ink-muted shrink-0">
            Quick template:
          </label>
          <select
            id="dossier-template-fill"
            defaultValue=""
            onChange={(e) => {
              if (e.target.value) applyTemplate(e.target.value);
              e.target.value = '';
            }}
            className="flex-1 rounded-lg bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
          >
            <option value="">Choose a reason template to prefill...</option>
            {availableTemplates.map((t) => (
              <option key={t.id} value={t.id}>
                {t.name} ({t.action})
              </option>
            ))}
          </select>
        </div>
      )}
      {/* Issue Warning */}
      <form
        onSubmit={submitWarn}
        className="rounded-xl bg-inset/45 border border-line p-4 space-y-3"
      >
        <div className="flex items-center gap-2">
          <ExclamationTriangleIcon className="h-4 w-4 text-ochre-ink" aria-hidden="true" />
          <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
            Issue Warning
          </h4>
        </div>
        <div className="flex gap-2">
          <button
            type="button"
            aria-pressed={severity === 'yellow'}
            onClick={() => setSeverity('yellow')}
            className={`wlm-pressable flex-1 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
              severity === 'yellow'
                ? 'bg-ochre-bg border-ochre-border text-ochre-ink'
                : 'bg-card border-line text-ink-muted hover:text-ink hover:bg-hover'
            }`}
          >
            Yellow Warning
          </button>
          <button
            type="button"
            aria-pressed={severity === 'red'}
            onClick={() => setSeverity('red')}
            className={`wlm-pressable flex-1 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
              severity === 'red'
                ? 'bg-clay-bg border-clay-border text-clay-ink'
                : 'bg-card border-line text-ink-muted hover:text-ink hover:bg-hover'
            }`}
          >
            Red Warning
          </button>
        </div>
        <textarea
          rows={2}
          required
          maxLength={450}
          aria-label="Warning reason"
          value={warnReason}
          onChange={(e) => setWarnReason(e.target.value)}
          placeholder="Explain what happened clearly so staff and the member understand..."
          className="w-full rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
        />
        <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
          <input
            type="checkbox"
            checked={warnDm}
            onChange={(e) => setWarnDm(e.target.checked)}
            className="rounded border-line-strong bg-card accent-accent"
          />
          Send a polite private DM notice to this member
        </label>
        <button
          type="submit"
          disabled={busy || !warnReason.trim()}
          className={`wlm-pressable w-full py-2 rounded-lg text-xs font-semibold text-on-accent hover:opacity-90 disabled:opacity-50 ${
            severity === 'red' ? 'bg-clay-fill' : 'bg-ochre-fill'
          }`}
        >
          {busy ? 'Issuing Warning...' : 'Issue Warning'}
        </button>
      </form>

      {/* Timeout */}
      {dossier.in_guild && perms.can_timeout && (
        <div className="rounded-xl bg-inset/45 border border-line p-4 space-y-3">
          <div className="flex items-center gap-2">
            <ClockIcon className="h-4 w-4 text-ochre-ink" aria-hidden="true" />
            <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              {isTimedOut ? 'Manage Active Timeout' : 'Time Out Member'}
            </h4>
          </div>
          {isTimedOut && (
            <div className="rounded-xl bg-sage-bg border border-sage-border p-3 space-y-2">
              <p className="text-xs text-sage-ink">
                This member is currently timed out. You can lift their timeout right away below.
              </p>
              <button
                type="button"
                disabled={busy}
                onClick={handleLiftTimeout}
                className="wlm-pressable w-full py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
              >
                {busy ? 'Lifting...' : 'Lift Timeout Early'}
              </button>
            </div>
          )}
          <form onSubmit={submitTimeout} className="space-y-3">
            <div className="flex flex-wrap gap-1.5">
              {TIMEOUT_PRESETS.map((p) => (
                <button
                  key={p.minutes}
                  type="button"
                  aria-pressed={Number(durationMinutes) === p.minutes}
                  onClick={() => setDurationMinutes(String(p.minutes))}
                  className={`wlm-pressable px-2.5 py-1 rounded-md font-mono tabular-nums text-xs font-medium border transition-colors ${
                    Number(durationMinutes) === p.minutes
                      ? 'bg-accent-soft border-accent-border text-accent-ink'
                      : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
                  }`}
                >
                  {p.label}
                </button>
              ))}
            </div>
            <div className="flex items-center gap-2">
              <label className="text-xs text-ink-muted shrink-0" htmlFor="dossier-timeout-mins">
                Minutes:
              </label>
              <input
                id="dossier-timeout-mins"
                type="number"
                min={1}
                max={40320}
                value={durationMinutes}
                onChange={(e) => setDurationMinutes(e.target.value)}
                className="w-28 rounded-lg bg-card border border-line px-2.5 py-1 font-mono tabular-nums text-sm text-ink"
              />
            </div>
            <textarea
              rows={2}
              required
              maxLength={450}
              aria-label="Timeout reason"
              value={timeoutReason}
              onChange={(e) => setTimeoutReason(e.target.value)}
              placeholder="Reason for the timeout..."
              className="w-full rounded-lg bg-card border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
            />
            <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
              <input
                type="checkbox"
                checked={timeoutDm}
                onChange={(e) => setTimeoutDm(e.target.checked)}
                className="rounded border-line-strong bg-card accent-accent"
              />
              Send a private DM letting them know when their timeout ends
            </label>
            <button
              type="submit"
              disabled={busy || !timeoutReason.trim() || !Number(durationMinutes)}
              className="wlm-pressable w-full py-2 rounded-lg text-xs font-semibold bg-ochre-fill hover:opacity-90 text-on-accent disabled:opacity-50"
            >
              {busy ? 'Applying Timeout...' : 'Apply Timeout'}
            </button>
          </form>
        </div>
      )}

      {/* Danger Zone: Kick, Ban / Softban, Unban */}
      {(perms.can_kick || perms.can_ban) && (
        <section className="rounded-xl bg-clay-bg/55 border border-clay-border p-4 space-y-4">
          <div className="flex items-center justify-between gap-2">
            <h4 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-clay-ink">
              Danger Zone · Server Removals
            </h4>
            <span className="text-[11px] text-clay-ink/80">
              Logged to Discord &amp; moderation log
            </span>
          </div>

          {/* Kick */}
          {dossier.in_guild && perms.can_kick && (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                if (kickReason.trim()) setConfirmKick(true);
              }}
              className="space-y-2.5 pb-4 border-b border-clay-border/60"
            >
              <div className="flex items-center gap-1.5 text-xs font-semibold text-clay-ink">
                <UserMinusIcon className="h-4 w-4" aria-hidden="true" />
                Kick Member
              </div>
              <input
                type="text"
                required
                maxLength={450}
                value={kickReason}
                onChange={(e) => setKickReason(e.target.value)}
                placeholder="Reason for kicking (required)..."
                aria-label="Kick reason"
                className="w-full rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink placeholder:text-ink-muted"
              />
              <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                <input
                  type="checkbox"
                  checked={kickDm}
                  onChange={(e) => setKickDm(e.target.checked)}
                  className="rounded border-line-strong bg-card accent-ochre-fill"
                />
                Send a DM explaining why they were removed before kicking
              </label>
              <button
                type="submit"
                disabled={busy || !kickReason.trim()}
                className="wlm-pressable w-full py-2 rounded-lg text-xs font-semibold bg-ochre-fill hover:opacity-90 text-on-accent disabled:opacity-50"
              >
                Kick {displayName}
              </button>
            </form>
          )}

          {/* Unban (when currently banned) */}
          {isBanned && perms.can_ban && (
            <div className="space-y-2.5">
              <div className="rounded-lg bg-clay-bg border border-clay-border p-3 text-xs text-clay-ink">
                <p className="font-semibold">This user is currently banned from the server.</p>
                {dossier.ban_info?.reason && (
                  <p className="text-ink mt-1">Ban reason: {dossier.ban_info.reason}</p>
                )}
              </div>
              <input
                type="text"
                maxLength={450}
                value={unbanReason}
                onChange={(e) => setUnbanReason(e.target.value)}
                placeholder="Optional reason for unbanning..."
                aria-label="Unban reason"
                className="w-full rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink placeholder:text-ink-muted"
              />
              <button
                type="button"
                disabled={busy}
                onClick={() => setConfirmUnban(true)}
                className="wlm-pressable w-full py-2 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
              >
                Unban {displayName}
              </button>
            </div>
          )}

          {/* Ban / Softban (when not currently banned) */}
          {!isBanned && perms.can_ban && (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                if (banReason.trim()) setConfirmBan(true);
              }}
              className="space-y-2.5"
            >
              <div className="flex items-center gap-1.5 text-xs font-semibold text-clay-ink">
                <NoSymbolIcon className="h-4 w-4" aria-hidden="true" />
                Ban or Softban User
              </div>
              <textarea
                rows={2}
                required
                maxLength={450}
                value={banReason}
                onChange={(e) => setBanReason(e.target.value)}
                placeholder="Reason for ban (required)..."
                aria-label="Ban reason"
                className="w-full rounded-lg bg-card border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted"
              />
              <div className="flex items-center gap-2">
                <label className="text-xs text-ink-muted shrink-0" htmlFor="dossier-ban-purge">
                  Delete messages:
                </label>
                <select
                  id="dossier-ban-purge"
                  value={banPurgeSecs}
                  onChange={(e) => setBanPurgeSecs(Number(e.target.value))}
                  className="flex-1 rounded-lg bg-card border border-line px-2.5 py-1.5 text-xs text-ink"
                >
                  {PURGE_OPTIONS.map((opt) => (
                    <option key={opt.seconds} value={opt.seconds}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>
              <div className="flex items-center gap-2">
                <label className="text-xs text-ink-muted shrink-0" htmlFor="dossier-ban-duration">
                  Ban duration:
                </label>
                <select
                  id="dossier-ban-duration"
                  value={softban ? '' : tempBanMinutes}
                  disabled={softban}
                  onChange={(e) => setTempBanMinutes(e.target.value)}
                  className="flex-1 rounded-lg bg-card border border-line px-2.5 py-1.5 text-xs text-ink disabled:opacity-50"
                >
                  {TEMP_BAN_OPTIONS.map((opt) => (
                    <option key={opt.label} value={opt.minutes}>
                      {opt.label}
                    </option>
                  ))}
                  {isCustomTempBan && (
                    <option value={tempBanMinutes}>
                      Temporary: {tempBanDurationText} (from template)
                    </option>
                  )}
                </select>
              </div>
              <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                <input
                  type="checkbox"
                  checked={softban}
                  onChange={(e) => {
                    setSoftban(e.target.checked);
                    if (e.target.checked) setTempBanMinutes('');
                  }}
                  className="rounded border-line-strong bg-card accent-clay-fill"
                />
                Softban (ban &amp; immediately unban to purge spam without a permanent ban)
              </label>
              {dossier.in_guild && (
                <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                  <input
                    type="checkbox"
                    checked={banDm}
                    onChange={(e) => setBanDm(e.target.checked)}
                    className="rounded border-line-strong bg-card accent-accent"
                  />
                  Send a private DM notice before banning
                </label>
              )}
              <button
                type="submit"
                disabled={busy || !banReason.trim()}
                className="wlm-pressable w-full py-2 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent disabled:opacity-50"
              >
                {softban
                  ? `Softban ${displayName}`
                  : tempBanMinutes
                    ? `Temporarily Ban ${displayName} (${tempBanDurationText})`
                    : `Ban ${displayName}`}
              </button>
            </form>
          )}
        </section>
      )}

      <ConfirmDialog
        open={confirmKick}
        variant="danger"
        title={`Kick ${displayName}?`}
        description={`They will be removed from the server with reason: "${kickReason.trim()}". They can rejoin if given a new invite.`}
        confirmLabel="Kick Member"
        busy={busy}
        onConfirm={executeKick}
        onCancel={() => setConfirmKick(false)}
      />

      <ConfirmDialog
        open={confirmBan}
        variant="danger"
        title={
          softban
            ? `Softban ${displayName}?`
            : tempBanMinutes
              ? `Temporarily ban ${displayName}?`
              : `Ban ${displayName}?`
        }
        description={
          softban
            ? `This will ban and immediately unban ${displayName} to remove them and purge selected messages. Reason: "${banReason.trim()}".`
            : tempBanMinutes
              ? `This will temporarily ban ${displayName} for ${tempBanDurationText} and automatically unban them when it expires. Reason: "${banReason.trim()}".`
              : `This will permanently ban ${displayName} from the server until unbanned by staff. Reason: "${banReason.trim()}".`
        }
        confirmLabel={
          softban
            ? 'Confirm Softban'
            : tempBanMinutes
              ? 'Confirm Temporary Ban'
              : 'Confirm Permanent Ban'
        }
        busy={busy}
        onConfirm={executeBan}
        onCancel={() => setConfirmBan(false)}
      />

      <ConfirmDialog
        open={confirmUnban}
        variant="warning"
        title={`Unban ${displayName}?`}
        description="This removes their server ban so they are allowed to rejoin with a valid invite."
        confirmLabel="Unban User"
        busy={busy}
        onConfirm={executeUnban}
        onCancel={() => setConfirmUnban(false)}
      />
    </div>
  );
}
