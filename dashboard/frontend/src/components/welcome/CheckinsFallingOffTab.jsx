import React, { useCallback, useEffect, useState } from 'react';
import {
  ArrowPathIcon,
  BellAlertIcon,
  EnvelopeIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError } from '../../api';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { formatNumber } from '../../utils/format';
import TimeDisplay from '../TimeDisplay';

const STATUS_LABEL = {
  pending: 'Scheduled',
  sent: 'Sent',
  dm_closed: 'DMs Closed',
  opted_out: 'Opted Out',
  cancelled: 'Cancelled',
  failed: 'Failed',
};

const RESPONSE_LABEL = {
  doing_great: 'Doing great',
  need_help: 'Asked for help',
  paused: 'Paused check-ins',
};

export default function CheckinsFallingOffTab({ isAdmin, onRefreshQueue }) {
  const toast = useToast();
  const { channels } = useGuildMetadata();
  const [overview, setOverview] = useState(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [sweeping, setSweeping] = useState(false);

  // Admin form state
  const [checkinEnabled, setCheckinEnabled] = useState(false);
  const [delaysText, setDelaysText] = useState('24, 72, 168');
  const [tpl1, setTpl1] = useState('');
  const [tpl2, setTpl2] = useState('');
  const [tpl3, setTpl3] = useState('');
  const [fallingOffEnabled, setFallingOffEnabled] = useState(false);
  const [fallingOffDays, setFallingOffDays] = useState(7);
  const [fallingOffChannelId, setFallingOffChannelId] = useState('');
  const loadGuard = useAbortableRequest();

  const loadOverview = useCallback(async () => {
    const { signal, isCurrent } = loadGuard.begin();
    try {
      setLoading(true);
      const res = await apiFetch('/api/welcome-wagon/checkins/overview', { signal });
      if (!isCurrent()) return;
      setOverview(res);
      const s = res.settings;
      setCheckinEnabled(Boolean(s.checkin_dms_enabled));
      setDelaysText((s.checkin_delays_hours || [24, 72, 168]).join(', '));
      setTpl1(s.checkin_templates?.[0] || '');
      setTpl2(s.checkin_templates?.[1] || '');
      setTpl3(s.checkin_templates?.[2] || '');
      setFallingOffEnabled(Boolean(s.falling_off_enabled));
      setFallingOffDays(s.falling_off_days || 7);
      setFallingOffChannelId(s.falling_off_channel_id || '');
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message);
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [toast, loadGuard]);

  useEffect(() => {
    loadOverview();
  }, [loadOverview]);

  const handleSave = async (e) => {
    e.preventDefault();
    const parsedDelays = delaysText
      .split(',')
      .map((s) => Number.parseInt(s.trim(), 10))
      .filter((n) => Number.isFinite(n) && n > 0);
    if (parsedDelays.length < 1 || parsedDelays.length > 3) {
      toast.error('Enter between 1 and 3 positive hour intervals separated by commas (e.g. 24, 72, 168).');
      return;
    }

    const templates = [tpl1, tpl2, tpl3];
    while (templates.length > 0 && !templates[templates.length - 1].trim()) {
      templates.pop();
    }

    try {
      setSaving(true);
      await apiFetch('/api/welcome-wagon/checkins/settings', {
        method: 'PUT',
        body: JSON.stringify({
          checkin_dms_enabled: checkinEnabled,
          checkin_delays_hours: parsedDelays,
          checkin_templates: templates,
          falling_off_enabled: fallingOffEnabled,
          falling_off_days: Number(fallingOffDays) || 7,
          falling_off_channel_id: fallingOffChannelId || null,
        }),
      });
      toast.success('Saved Check-In DM & Falling-Off Detection settings.');
      await loadOverview();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSaving(false);
    }
  };

  const handleRunSweep = async () => {
    try {
      setSweeping(true);
      const res = await apiFetch('/api/welcome-wagon/falling-off/run', { method: 'POST' });
      toast.success(
        `Falling-off sweep complete: ${res.flagged_count} quiet newcomer(s) flagged${
          res.departed_cleaned ? `, ${res.departed_cleaned} departed cleaned up` : ''
        }.`
      );
      await loadOverview();
      if (onRefreshQueue) await onRefreshQueue();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSweeping(false);
    }
  };

  const textChannels = (channels || []).filter((c) => c.kind === 'text' || c.kind === 'news');
  const stats = overview?.stats || {};

  if (loading && !overview) {
    return <div className="text-sm text-ink-muted py-6">Loading check-in stats...</div>;
  }

  return (
    <div className="space-y-5">
      {/* KPI summary */}
      <div className="wlm-ledger rounded-xl overflow-hidden bg-card grid grid-cols-2 sm:grid-cols-3 lg:grid-cols-6 divide-y sm:divide-y-0 divide-x divide-line">
        {[
          { label: 'Scheduled DMs', value: stats.pending || 0 },
          { label: 'Sent', value: stats.sent || 0 },
          { label: 'Doing Great', value: stats.responded_doing_great || 0 },
          { label: 'Asked for Help', value: stats.responded_need_help || 0 },
          { label: 'DMs Closed', value: stats.dm_closed || 0 },
          { label: 'Paused / Opt-Out', value: (stats.opted_out || 0) + (stats.responded_paused || 0) },
        ].map((card) => (
          <div key={card.label} className="p-4">
            <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted">
              {card.label}
            </p>
            <p className="font-mono text-xl font-bold text-ink tabular-nums mt-1">
              {formatNumber(card.value)}
            </p>
          </div>
        ))}
      </div>

      {/* Action bar for Welcome Wagon + Settings form for Admins */}
      <div className="wlm-ledger rounded-xl bg-card p-5 space-y-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h3 className="font-display text-base font-bold text-ink flex items-center gap-2">
              <EnvelopeIcon className="h-5 w-5 text-accent-ink" aria-hidden="true" />
              Automated Check-In DMs &amp; Falling-Off Detection
            </h3>
            <p className="text-xs text-ink-muted mt-0.5">
              Gently check in after approval (honoring GDPR opt-outs) and highlight quiet newcomers
              with 0 messages &amp; 0 XP.
            </p>
          </div>
          <button
            type="button"
            disabled={sweeping}
            onClick={handleRunSweep}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-xl text-xs font-semibold bg-accent-soft border border-accent-border text-accent-ink hover:opacity-90 disabled:opacity-50"
          >
            <BellAlertIcon className="h-4 w-4" aria-hidden="true" />
            {sweeping ? 'Checking...' : 'Run Falling-Off Sweep Now'}
          </button>
        </div>

        {isAdmin ? (
          <form onSubmit={handleSave} className="space-y-5 pt-2 border-t border-line">
            <div className="grid grid-cols-1 lg:grid-cols-2 gap-5">
              {/* Check-In DMs Column */}
              <div className="space-y-3 rounded-xl bg-inset border border-line p-4">
                <label className="flex items-start gap-2.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={checkinEnabled}
                    onChange={(e) => setCheckinEnabled(e.target.checked)}
                    className="mt-1 rounded border-line text-accent focus:ring-accent"
                  />
                  <span>
                    <span className="block text-sm font-semibold text-ink">
                      Enable Automated Check-In DMs
                    </span>
                    <span className="block text-xs text-ink-muted mt-0.5">
                      Schedules up to 3 warm DMs for brand-new approved arrivals (never sent to
                      returning veterans or opted-out members).
                    </span>
                  </span>
                </label>

                <div>
                  <label htmlFor="checkin-delays" className="block text-xs font-semibold text-ink mb-1">
                    Delay Intervals (hours after approval, strictly increasing)
                  </label>
                  <input
                    id="checkin-delays"
                    type="text"
                    value={delaysText}
                    onChange={(e) => setDelaysText(e.target.value)}
                    placeholder="24, 72, 168"
                    className="w-full rounded-xl bg-card border border-line px-3 py-2 text-sm text-ink focus-visible:ring-2 focus-visible:ring-accent focus:border-accent"
                  />
                  <p className="text-[11px] text-ink-muted mt-1">
                    Default: 24h (Day 1), 72h (Day 3), 168h (Day 7). Max 3 steps, up to 720h.
                  </p>
                </div>

                <div className="space-y-2">
                  <p className="text-xs font-semibold text-ink">
                    Optional Custom Templates (leave blank for warm defaults; use{' '}
                    <code className="font-mono text-[11px]">{'{guild_name}'}</code>)
                  </p>
                  {[
                    ['Step 1 message', tpl1, setTpl1],
                    ['Step 2 message', tpl2, setTpl2],
                    ['Step 3 message', tpl3, setTpl3],
                  ].map(([label, val, setter]) => (
                    <textarea
                      key={label}
                      aria-label={label}
                      rows={2}
                      maxLength={1000}
                      value={val}
                      onChange={(e) => setter(e.target.value)}
                      placeholder={`${label} (optional)`}
                      className="w-full rounded-xl bg-card border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted focus-visible:ring-2 focus-visible:ring-accent focus:border-accent"
                    />
                  ))}
                </div>
              </div>

              {/* Falling-Off Detection Column */}
              <div className="space-y-3 rounded-xl bg-inset border border-line p-4">
                <label className="flex items-start gap-2.5 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={fallingOffEnabled}
                    onChange={(e) => setFallingOffEnabled(e.target.checked)}
                    className="mt-1 rounded border-line text-accent focus:ring-accent"
                  />
                  <span>
                    <span className="block text-sm font-semibold text-ink">
                      Enable Daily Falling-Off Detection
                    </span>
                    <span className="block text-xs text-ink-muted mt-0.5">
                      Flags approved newcomers who still have 0 messages and 0 XP after the window
                      below, and posts a quiet-newcomers digest for Welcome Wagon hosts.
                    </span>
                  </span>
                </label>

                <div>
                  <label htmlFor="falling-off-days" className="block text-xs font-semibold text-ink mb-1">
                    Quiet Window (days after approval)
                  </label>
                  <input
                    id="falling-off-days"
                    type="number"
                    min={1}
                    max={60}
                    value={fallingOffDays}
                    onChange={(e) => setFallingOffDays(e.target.value)}
                    className="w-32 rounded-xl bg-card border border-line px-3 py-2 text-sm text-ink focus-visible:ring-2 focus-visible:ring-accent focus:border-accent"
                  />
                </div>

                <div>
                  <label htmlFor="falling-off-channel" className="block text-xs font-semibold text-ink mb-1">
                    Falling-Off Digest Channel (optional override)
                  </label>
                  <select
                    id="falling-off-channel"
                    value={fallingOffChannelId}
                    onChange={(e) => setFallingOffChannelId(e.target.value)}
                    className="w-full rounded-xl bg-card border border-line px-3 py-2 text-sm text-ink focus-visible:ring-2 focus-visible:ring-accent focus:border-accent"
                  >
                    <option value="">Use default Welcome Wagon Report channel</option>
                    {textChannels.map((ch) => (
                      <option key={ch.id} value={ch.id}>
                        #{ch.name}
                      </option>
                    ))}
                  </select>
                </div>
              </div>
            </div>

            <div className="flex justify-end">
              <button
                type="submit"
                disabled={saving}
                className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
              >
                {saving ? 'Saving...' : 'Save Check-In & Falling-Off Settings'}
              </button>
            </div>
          </form>
        ) : (
          <p className="text-xs text-ink-muted pt-2 border-t border-line">
            Check-in DMs are currently{' '}
            <strong className="text-ink">
              {overview?.settings?.checkin_dms_enabled ? 'Enabled' : 'Disabled'}
            </strong>
            ; Falling-Off Detection is{' '}
            <strong className="text-ink">
              {overview?.settings?.falling_off_enabled
                ? `Enabled (${overview.settings.falling_off_days}d)`
                : 'Disabled'}
            </strong>
            . Server admins can adjust these settings here.
          </p>
        )}
      </div>

      {/* Recent Deliveries */}
      <div className="wlm-ledger rounded-xl bg-card overflow-hidden">
        <div className="px-5 py-3.5 border-b border-line flex items-center justify-between">
          <h4 className="font-display text-sm font-bold text-ink">Recent Check-In Deliveries</h4>
          <button
            type="button"
            onClick={loadOverview}
            className="inline-flex items-center gap-1 text-xs text-ink-muted hover:text-ink"
          >
            <ArrowPathIcon className="h-3.5 w-3.5" aria-hidden="true" />
            Refresh
          </button>
        </div>
        {(overview?.recent_deliveries || []).length === 0 ? (
          <div className="p-6 text-center text-sm text-ink-muted">
            No check-in DMs have been scheduled yet.
          </div>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead className="bg-inset text-ink-muted uppercase tracking-wider border-b border-line">
                <tr>
                  <th className="py-2.5 px-4">Member</th>
                  <th className="py-2.5 px-4">Step</th>
                  <th className="py-2.5 px-4">Status</th>
                  <th className="py-2.5 px-4">Member Reply</th>
                  <th className="py-2.5 px-4">Scheduled / Sent</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line">
                {overview.recent_deliveries.map((row) => (
                  <tr key={row.id} className="hover:bg-hover/60">
                    <td className="py-2.5 px-4 font-medium text-ink">{row.display_name}</td>
                    <td className="py-2.5 px-4 tabular-nums text-ink-secondary">
                      Check-In #{row.step_index}
                    </td>
                    <td className="py-2.5 px-4 text-ink-secondary">
                      {STATUS_LABEL[row.status] || row.status}
                    </td>
                    <td className="py-2.5 px-4 text-ink-secondary">
                      {row.member_response ? RESPONSE_LABEL[row.member_response] || row.member_response : 'None'}
                    </td>
                    <td className="py-2.5 px-4 text-ink-muted">
                      <TimeDisplay value={row.sent_at || row.scheduled_for} />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}
