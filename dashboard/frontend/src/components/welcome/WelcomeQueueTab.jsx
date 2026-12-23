import React, { useMemo, useRef, useState } from 'react';
import {
  ArrowUturnLeftIcon,
  CheckCircleIcon,
  ExclamationTriangleIcon,
  HandRaisedIcon,
  PencilSquareIcon,
  ShieldExclamationIcon,
  UserCircleIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, getActiveGuildId } from '../../api';
import { useGuilds } from '../../context/GuildContext';
import { useToast } from '../../context/ToastContext';
import { formatNumber } from '../../utils/format';
import { useModalEscape } from '../modalStack';
import { useFocusTrap } from '../../hooks/useFocusTrap';
import { useLinkedFilter } from '../../hooks/useLinkedFilter';
import ModalPortal from '../ModalPortal';
import TimeDisplay from '../TimeDisplay';

const STATUS_BADGE = {
  pending: {
    label: 'Needs Welcome',
    cls: 'bg-ochre-bg border-ochre-border text-ochre-ink',
  },
  claimed: {
    label: 'Claimed',
    cls: 'bg-accent-soft border-accent-border text-accent-ink',
  },
  engaged: {
    label: 'Engaged',
    cls: 'bg-sage-bg border-sage-border text-sage-ink',
  },
  escalated: {
    label: 'Escalated',
    cls: 'bg-clay-bg border-clay-border text-clay-ink',
  },
};

const CHECKIN_REPLY_LABELS = {
  doing_great: 'Replied: Doing great',
  need_help: 'Replied: Asked for help',
  paused: 'Paused check-ins',
};

export default function WelcomeQueueTab({
  queueData,
  user,
  canModerate,
  canWelcome,
  isAdmin,
  onOpenDossier,
  onRefresh,
}) {
  const toast = useToast();
  const { selectedGuildId } = useGuilds();
  // Without the welcome role, the calls for help are what there is to do here.
  const [filter, setFilter] = useLinkedFilter(
    'show',
    ['all', 'to_welcome', 'pending', ...(canWelcome ? ['mine'] : []), 'falling_off', 'escalated', 'engaged'],
    canWelcome ? 'all' : 'escalated'
  );
  const [busyUserId, setBusyUserId] = useState(null);
  const [editingNoteId, setEditingNoteId] = useState(null);
  const [noteDraft, setNoteDraft] = useState('');
  const [escalateTarget, setEscalateTarget] = useState(null);
  const [escalateReason, setEscalateReason] = useState('');
  const escalateModalRef = useRef(null);

  const escalateBusy = Boolean(escalateTarget && busyUserId === escalateTarget.user_id);
  const closeEscalateModal = () => {
    if (escalateBusy) return;
    setEscalateTarget(null);
    setEscalateReason('');
  };
  useFocusTrap(escalateModalRef, Boolean(escalateTarget));
  useModalEscape(Boolean(escalateTarget), closeEscalateModal, escalateBusy);

  const myUserId = user?.user_id || '';
  const counts = queueData?.counts || {
    pending: 0,
    claimed: 0,
    engaged: 0,
    escalated: 0,
    falling_off: 0,
    claimed_by_me: 0,
  };

  const items = useMemo(() => {
    const all = queueData?.items || [];
    return all.filter((item) => {
      if (filter === 'to_welcome') return ['pending', 'claimed'].includes(item.status);
      if (filter === 'pending') return item.status === 'pending';
      if (filter === 'mine') {
        return myUserId && item.claimed_by === myUserId && ['claimed', 'escalated'].includes(item.status);
      }
      if (filter === 'falling_off') return Boolean(item.falling_off_flagged_at);
      if (filter === 'escalated') return item.status === 'escalated';
      if (filter === 'engaged') return item.status === 'engaged';
      return true;
    });
  }, [queueData, filter, myUserId]);

  const handleClaim = async (item, force = false) => {
    try {
      setBusyUserId(item.user_id);
      await apiFetch(`/api/welcome-wagon/queue/${encodeURIComponent(item.user_id)}/claim`, {
        method: 'POST',
        body: JSON.stringify({ force }),
      });
      toast.success(`Claimed ${item.display_name} for welcoming.`);
      await onRefresh();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyUserId(null);
    }
  };

  const handleUnclaim = async (item) => {
    try {
      setBusyUserId(item.user_id);
      await apiFetch(`/api/welcome-wagon/queue/${encodeURIComponent(item.user_id)}/unclaim`, {
        method: 'POST',
      });
      toast.info(`Released claim on ${item.display_name}.`);
      await onRefresh();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyUserId(null);
    }
  };

  const handleRevertEngaged = async (userId, displayName, originGuildId = null) => {
    const scopedGuildId = originGuildId || selectedGuildId || getActiveGuildId() || user?.guild_id || null;
    try {
      setBusyUserId(userId);
      await apiFetch(`/api/welcome-wagon/queue/${encodeURIComponent(userId)}/revert`, {
        method: 'POST',
        ...(scopedGuildId ? { guildId: scopedGuildId } : {}),
      });
      toast.info(`Reverted ${displayName} from Engaged back to the active queue.`);
      if (!scopedGuildId || getActiveGuildId() === scopedGuildId) {
        await onRefresh();
      }
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyUserId(null);
    }
  };

  const handleEngage = async (item) => {
    const originGuildId = selectedGuildId || getActiveGuildId() || user?.guild_id || null;
    try {
      setBusyUserId(item.user_id);
      await apiFetch(`/api/welcome-wagon/queue/${encodeURIComponent(item.user_id)}/engage`, {
        method: 'POST',
        ...(originGuildId ? { guildId: originGuildId } : {}),
      });
      toast.success(`Marked ${item.display_name} as engaged.`, 8500, {
        label: 'Undo',
        onClick: () => handleRevertEngaged(item.user_id, item.display_name, originGuildId),
      });
      await onRefresh();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyUserId(null);
    }
  };

  const handleSaveNote = async (item) => {
    try {
      setBusyUserId(item.user_id);
      await apiFetch(`/api/welcome-wagon/queue/${encodeURIComponent(item.user_id)}/note`, {
        method: 'PUT',
        body: JSON.stringify({ notes: noteDraft }),
      });
      toast.success(`Saved volunteer note for ${item.display_name}.`);
      setEditingNoteId(null);
      await onRefresh();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyUserId(null);
    }
  };

  const handleConfirmEscalate = async (e) => {
    e.preventDefault();
    if (!escalateTarget || !escalateReason.trim()) return;
    try {
      setBusyUserId(escalateTarget.user_id);
      await apiFetch(
        `/api/welcome-wagon/queue/${encodeURIComponent(escalateTarget.user_id)}/escalate`,
        {
          method: 'POST',
          body: JSON.stringify({ reason: escalateReason.trim() }),
        }
      );
      toast.warning(`Escalated ${escalateTarget.display_name} to moderators.`);
      setEscalateTarget(null);
      setEscalateReason('');
      await onRefresh();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyUserId(null);
    }
  };

  const handleResolveEscalation = async (item, nextStatus = 'pending') => {
    try {
      setBusyUserId(item.user_id);
      await apiFetch(
        `/api/welcome-wagon/queue/${encodeURIComponent(item.user_id)}/resolve-escalation`,
        {
          method: 'POST',
          body: JSON.stringify({ next_status: nextStatus }),
        }
      );
      toast.success(`Resolved escalation for ${item.display_name}.`);
      await onRefresh();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusyUserId(null);
    }
  };

  const filterOptions = [
    { id: 'all', label: `All Active (${queueData?.total ?? queueData?.items?.length ?? 0})` },
    { id: 'to_welcome', label: `To Welcome (${counts.pending + counts.claimed})` },
    { id: 'pending', label: `Unclaimed (${counts.pending})` },
    ...(canWelcome ? [{ id: 'mine', label: `Claimed by Me (${counts.claimed_by_me})` }] : []),
    { id: 'falling_off', label: `Falling Off (${counts.falling_off})` },
    { id: 'escalated', label: `Escalated (${counts.escalated})` },
    { id: 'engaged', label: `Engaged (${counts.engaged})` },
  ];

  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center gap-2">
        {filterOptions.map((opt) => (
          <button
            key={opt.id}
            type="button"
            aria-pressed={filter === opt.id}
            onClick={() => setFilter(opt.id)}
            className={`px-3 py-1.5 rounded-lg text-xs font-semibold border transition-colors ${
              filter === opt.id
                ? 'bg-accent text-on-accent border-accent'
                : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
            }`}
          >
            {opt.label}
          </button>
        ))}
      </div>

      {items.length === 0 ? (
        <div className="wlm-ledger rounded-xl bg-card p-8 text-center text-sm text-ink-muted">
          {queueData?.items?.length < queueData?.total
            ? 'No loaded newcomers match. Load more entries or change your filter.'
            : 'No newcomers match this filter right now.'}
        </div>
      ) : (
        <div className="wlm-ledger rounded-xl bg-card overflow-hidden divide-y divide-line">
          {items.map((item) => {
            const badge = STATUS_BADGE[item.status] || STATUS_BADGE.pending;
            const busy = busyUserId === item.user_id;
            const claimedByMe = Boolean(myUserId && item.claimed_by === myUserId);
            const claimedByOther = Boolean(item.claimed_by && !claimedByMe);
            const isEditingNote = editingNoteId === item.user_id;

            return (
              <div
                key={item.user_id}
                className="p-4 sm:p-5 space-y-3"
              >
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="flex items-start gap-3 min-w-0">
                    {item.avatar_url ? (
                      <img
                        src={item.avatar_url}
                        alt=""
                        className="h-10 w-10 rounded-full object-cover border border-line shrink-0"
                      />
                    ) : (
                      <UserCircleIcon className="h-10 w-10 text-ink-muted shrink-0" />
                    )}
                    <div className="min-w-0 space-y-1">
                      <div className="flex flex-wrap items-center gap-2">
                        {canModerate ? (
                          <button
                            type="button"
                            onClick={() => onOpenDossier(item.user_id)}
                            className="font-semibold text-sm text-ink hover:text-accent-ink transition-colors text-left"
                          >
                            {item.display_name}
                          </button>
                        ) : (
                          <span className="font-semibold text-sm text-ink">{item.display_name}</span>
                        )}
                        <span
                          className={`inline-flex items-center px-2 py-0.5 rounded-full text-[11px] font-semibold border ${badge.cls}`}
                        >
                          {badge.label}
                        </span>
                        {item.falling_off_flagged_at && (
                          <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full text-[11px] font-semibold bg-ochre-bg border border-ochre-border text-ochre-ink">
                            <ExclamationTriangleIcon className="h-3 w-3" aria-hidden="true" />
                            Quiet / Falling Off
                          </span>
                        )}
                        {item.last_checkin_response && (
                          <span className="inline-flex items-center px-2 py-0.5 rounded-full text-[11px] font-medium bg-inset border border-line text-ink-secondary">
                            {CHECKIN_REPLY_LABELS[item.last_checkin_response] || item.last_checkin_response}
                          </span>
                        )}
                      </div>
                      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-ink-muted">
                        <span className="tabular-nums">
                          {formatNumber(item.message_count)} msgs · {formatNumber(item.xp)} XP
                        </span>
                        {item.approved_at && (
                          <span>
                            Approved <TimeDisplay value={item.approved_at} />
                          </span>
                        )}
                        {item.claimed_by_name && (
                          <span>
                            Claimed by <strong className="text-ink-secondary">{item.claimed_by_name}</strong>
                          </span>
                        )}
                        {(item.checkins_sent > 0 || item.checkins_pending > 0) && (
                          <span>
                            Check-ins: {item.checkins_sent} sent, {item.checkins_pending} scheduled
                          </span>
                        )}
                      </div>
                    </div>
                  </div>

                  {/* Primary Action Row */}
                  <div className="flex flex-wrap items-center gap-2">
                    {canWelcome && !item.claimed_by && item.status !== 'engaged' && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleClaim(item, false)}
                        className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                      >
                        <HandRaisedIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Claim
                      </button>
                    )}
                    {canWelcome && claimedByMe && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleUnclaim(item)}
                        className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold bg-card border border-line hover:bg-hover text-ink-secondary disabled:opacity-50"
                      >
                        Unclaim
                      </button>
                    )}
                    {claimedByOther && isAdmin && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleClaim(item, true)}
                        className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold bg-ochre-bg border border-ochre-border text-ochre-ink disabled:opacity-50"
                      >
                        Take Over
                      </button>
                    )}
                    {canWelcome && (item.status !== 'engaged' ? (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleEngage(item)}
                        className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold bg-sage-bg border border-sage-border text-sage-ink hover:opacity-90 disabled:opacity-50"
                      >
                        <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Mark Engaged
                      </button>
                    ) : (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleRevertEngaged(item.user_id, item.display_name)}
                        className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold bg-card border border-line hover:bg-hover text-ink-secondary disabled:opacity-50"
                      >
                        <ArrowUturnLeftIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Revert Engaged
                      </button>
                    ))}
                    {item.status !== 'escalated' ? canWelcome && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => {
                          setEscalateTarget(item);
                          setEscalateReason('');
                        }}
                        className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold bg-clay-bg border border-clay-border text-clay-ink hover:opacity-90 disabled:opacity-50"
                      >
                        <ShieldExclamationIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Escalate
                      </button>
                    ) : (
                      canModerate && (
                        <button
                          type="button"
                          disabled={busy}
                          onClick={() => handleResolveEscalation(item, 'pending')}
                          className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-xl text-xs font-semibold bg-accent-soft border border-accent-border text-accent-ink disabled:opacity-50"
                        >
                          Resolve Escalation
                        </button>
                      )
                    )}
                    {canWelcome && (
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => {
                          if (isEditingNote) {
                            setEditingNoteId(null);
                          } else {
                            setEditingNoteId(item.user_id);
                            setNoteDraft(item.notes || '');
                          }
                        }}
                        className="wlm-pressable inline-flex items-center gap-1 px-2.5 py-1.5 rounded-xl text-xs font-medium bg-card border border-line hover:bg-hover text-ink-secondary"
                      >
                        <PencilSquareIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        {item.notes ? 'Edit Note' : 'Add Note'}
                      </button>
                    )}
                  </div>
                </div>

                {item.escalation_reason && (
                  <div className="rounded-xl bg-clay-bg/70 border border-clay-border px-3.5 py-2.5 text-xs text-clay-ink">
                    <strong>Escalation note:</strong> {item.escalation_reason}
                    {item.escalated_by_name && ` (by ${item.escalated_by_name})`}
                  </div>
                )}

                {item.notes && !isEditingNote && (
                  <div className="rounded-xl bg-inset border border-line px-3.5 py-2.5 text-xs text-ink-secondary">
                    <strong className="text-ink">Volunteer note:</strong> {item.notes}
                  </div>
                )}

                {isEditingNote && (
                  <div className="rounded-xl bg-inset border border-line p-3 space-y-2.5">
                    <label
                      htmlFor={`ww-note-${item.user_id}`}
                      className="block text-xs font-semibold text-ink"
                    >
                      Volunteer handoff note (private to welcome team &amp; staff)
                    </label>
                    <textarea
                      id={`ww-note-${item.user_id}`}
                      rows={2}
                      maxLength={1000}
                      value={noteDraft}
                      onChange={(e) => setNoteDraft(e.target.value)}
                      placeholder="e.g. Welcomed in the intro channel, interested in astronomy and cooking..."
                      className="w-full rounded-xl bg-card border border-line px-3 py-2 text-xs text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
                    />
                    <div className="flex items-center justify-end gap-2">
                      <button
                        type="button"
                        onClick={() => setEditingNoteId(null)}
                        className="px-3 py-1.5 rounded-lg text-xs font-medium text-ink-secondary hover:bg-hover"
                      >
                        Cancel
                      </button>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => handleSaveNote(item)}
                        className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                      >
                        Save Note
                      </button>
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* Escalate Modal */}
      {escalateTarget && (
        <ModalPortal>
          <div
            className="fixed inset-0 z-50 flex items-center justify-center p-4 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            role="dialog"
            aria-modal="true"
            aria-labelledby="escalate-modal-title"
            onClick={(e) => {
              if (e.target === e.currentTarget) closeEscalateModal();
            }}
          >
          <form
            ref={escalateModalRef}
            tabIndex={-1}
            onSubmit={handleConfirmEscalate}
            className="wlm-popover w-full max-w-md rounded-2xl p-6 space-y-4 focus:outline-none"
          >
            <div>
              <h2 id="escalate-modal-title" className="font-display text-base font-bold text-ink">
                Escalate {escalateTarget.display_name} to Moderators
              </h2>
              <p className="text-xs text-ink-muted mt-1 leading-relaxed">
                This marks the member as Escalated in the Welcome Queue and posts a private alert
                card to your moderator log channel.
              </p>
            </div>
            <div>
              <label htmlFor="escalate-reason" className="block text-xs font-semibold text-ink mb-1">
                What needs moderator attention?
              </label>
              <textarea
                id="escalate-reason"
                rows={3}
                required
                maxLength={500}
                value={escalateReason}
                onChange={(e) => setEscalateReason(e.target.value)}
                placeholder="Describe what happened or what support this newcomer needs..."
                className="w-full rounded-xl bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted focus:border-accent focus-visible:ring-2 focus-visible:ring-accent"
              />
            </div>
            <div className="flex items-center justify-end gap-2">
              <button
                type="button"
                disabled={escalateBusy}
                onClick={closeEscalateModal}
                className="px-3.5 py-2 rounded-xl text-xs font-semibold text-ink-secondary hover:bg-hover disabled:opacity-50"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={escalateBusy || !escalateReason.trim()}
                className="wlm-pressable px-4 py-2 rounded-xl text-xs font-semibold bg-clay-fill text-on-accent hover:opacity-90 disabled:opacity-50"
              >
                {escalateBusy ? 'Sending...' : 'Send Escalation'}
              </button>
            </div>
          </form>
          </div>
        </ModalPortal>
      )}
    </div>
  );
}
