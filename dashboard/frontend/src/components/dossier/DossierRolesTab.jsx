import React, { useMemo, useState } from 'react';
import {
  AcademicCapIcon,
  ArrowDownCircleIcon,
  ArrowUpCircleIcon,
  CheckCircleIcon,
  LockClosedIcon,
  MagnifyingGlassIcon,
  ShieldCheckIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../../api';
import { useGuildMetadata } from '../../context/GuildMetadataContext';
import { useToast } from '../../context/ToastContext';
import { resolveServerLabels, roleColorHex } from '../../utils/format';
import ConfirmDialog from '../ConfirmDialog';

const STAFF_TAG_LABELS = {
  moderator: 'Moderator Role',
  welcome_wagon: 'Welcome Team',
  member: 'Member Role',
  new_in_town: 'Newcomer Role',
  unapproved: 'Waiting Room',
  splatted: 'Tomato Cosmetic',
};

export function DossierRolesTab({ dossier, userId, displayName, onSuccess }) {
  const toast = useToast();
  const guildMeta = useGuildMetadata();
  const { textChannels } = guildMeta;

  const perms = dossier.actor_permissions || {};
  const manageableRoles = useMemo(() => dossier.manageable_roles || [], [dossier.manageable_roles]);
  const promotionTargets = useMemo(() => dossier.promotion_targets || [], [dossier.promotion_targets]);

  const labels = useMemo(
    () => resolveServerLabels({ guildMeta, roles: manageableRoles }),
    [guildMeta, manageableRoles]
  );

  const [busy, setBusy] = useState(false);

  // Approve form
  const [showApprove, setShowApprove] = useState(false);
  const [pronouns, setPronouns] = useState('');
  const [preferredName, setPreferredName] = useState('');

  // Graduate form
  const [showGraduate, setShowGraduate] = useState(false);
  const [gradAnnounce, setGradAnnounce] = useState(false);
  const [gradChannelId, setGradChannelId] = useState('');

  // Promotion / Demotion modal state
  const [promoTarget, setPromoTarget] = useState(null); // { roleId, roleName, direction }
  const [customPromoRoleId, setCustomPromoRoleId] = useState('');
  const [promoReason, setPromoReason] = useState('');
  const [promoDm, setPromoDm] = useState(true);
  const [promoAnnounce, setPromoAnnounce] = useState(false);
  const [promoChannelId, setPromoChannelId] = useState('');

  // Role diff editor
  const [roleSearch, setRoleSearch] = useState('');
  const [pendingAdds, setPendingAdds] = useState(() => new Set());
  const [pendingRemoves, setPendingRemoves] = useState(() => new Set());
  const [roleReason, setRoleReason] = useState('');

  // Ungraduate confirm
  const [confirmUngrad, setConfirmUngrad] = useState(false);

  const lifecycleStage = !dossier.is_approved
    ? 'waiting_room'
    : dossier.is_new_in_town
      ? 'new_in_town'
      : 'graduated';

  const customPromotableRoles = useMemo(
    () => manageableRoles.filter((r) => !r.assigned && r.can_toggle),
    [manageableRoles]
  );

  const filteredRoles = useMemo(() => {
    const q = roleSearch.trim().toLowerCase();
    const list = manageableRoles.filter((r) => !q || r.name.toLowerCase().includes(q));
    return [...list].sort((a, b) => {
      if (a.assigned !== b.assigned) return a.assigned ? -1 : 1;
      return b.position - a.position;
    });
  }, [manageableRoles, roleSearch]);

  const toggleRole = (role) => {
    if (!role.can_toggle) return;
    if (role.assigned) {
      setPendingRemoves((prev) => {
        const next = new Set(prev);
        if (next.has(role.id)) next.delete(role.id);
        else next.add(role.id);
        return next;
      });
    } else {
      setPendingAdds((prev) => {
        const next = new Set(prev);
        if (next.has(role.id)) next.delete(role.id);
        else next.add(role.id);
        return next;
      });
    }
  };

  const resetRoleDiff = () => {
    setPendingAdds(new Set());
    setPendingRemoves(new Set());
    setRoleReason('');
  };

  const handleApprove = async (e) => {
    e.preventDefault();
    try {
      setBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(userId)}/approve`, {
        method: 'POST',
        body: JSON.stringify({
          pronouns: pronouns.trim() || undefined,
          preferred_name: preferredName.trim() || undefined,
        }),
      });
      if (res.pronoun_warning) toast.warning(res.pronoun_warning, 9000);
      else toast.success(res.status === 'already_approved' ? `${displayName} is already approved.` : `Approved ${res.display_name}!`);
      setPronouns('');
      setPreferredName('');
      setShowApprove(false);
      resetRoleDiff();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const handleGraduate = async (e) => {
    e.preventDefault();
    try {
      setBusy(true);
      const res = await apiFetch(`/api/welcome-wagon/graduate/${encodeURIComponent(userId)}`, {
        method: 'POST',
        body: JSON.stringify({
          announce: gradAnnounce,
          channel_id: gradAnnounce && gradChannelId ? gradChannelId : undefined,
        }),
      });
      toast.success(
        res.announced
          ? `Graduated ${displayName} and posted a celebration announcement!`
          : `Graduated ${displayName} from ${labels.newcomerRole}!`
      );
      setShowGraduate(false);
      resetRoleDiff();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const handleUngraduate = async () => {
    try {
      setBusy(true);
      await apiFetch(`/api/welcome-wagon/ungraduate/${encodeURIComponent(userId)}`, {
        method: 'POST',
      });
      toast.success(`Returned ${displayName} to ${labels.newcomerRole}.`);
      setConfirmUngrad(false);
      resetRoleDiff();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const handleSubmitPromote = async (e) => {
    e.preventDefault();
    if (!promoTarget) return;
    try {
      setBusy(true);
      const isPromote = promoTarget.direction === 'promote';
      const res = await apiFetch(`/api/members/${encodeURIComponent(userId)}/promote`, {
        method: 'POST',
        body: JSON.stringify({
          target_role_id: promoTarget.roleId,
          direction: promoTarget.direction,
          reason: promoReason.trim() || undefined,
          dm_user: isPromote ? promoDm : false,
          announce: isPromote ? promoAnnounce : false,
          channel_id: isPromote && promoAnnounce && promoChannelId ? promoChannelId : undefined,
        }),
      });
      toast.success(
        isPromote
          ? `Promoted ${displayName} to @${res.role_name}${res.dm_sent ? ' (DM sent)' : ''}${res.announced ? ' · Announced' : ''}.`
          : `Removed @${res.role_name} from ${displayName}.`
      );
      setPromoTarget(null);
      setPromoReason('');
      setPromoAnnounce(false);
      resetRoleDiff();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  const handleApplyRoles = async (e) => {
    e.preventDefault();
    if (pendingAdds.size === 0 && pendingRemoves.size === 0) return;
    try {
      setBusy(true);
      const res = await apiFetch(`/api/members/${encodeURIComponent(userId)}/roles`, {
        method: 'POST',
        body: JSON.stringify({
          add_role_ids: Array.from(pendingAdds),
          remove_role_ids: Array.from(pendingRemoves),
          reason: roleReason.trim() || undefined,
        }),
      });
      toast.success(
        `Updated roles for ${displayName}: +${res.added_role_ids.length} added, -${res.removed_role_ids.length} removed.`
      );
      resetRoleDiff();
      onSuccess?.();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setBusy(false);
    }
  };

  if (!dossier.in_guild) {
    return (
      <div className="rounded-xl bg-inset/60 border border-line p-4 text-sm text-ink-muted">
        This user is not currently in the server, so live roles and promotions cannot be edited.
      </div>
    );
  }

  return (
    <div className="space-y-5">
      {/* Member Lifecycle Progression */}
      <section className="rounded-xl bg-inset/45 border border-line p-4 space-y-3">
        <div className="flex items-center justify-between gap-2">
          <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
            Community Lifecycle
          </h3>
          <span className="text-[11px] font-medium text-ink-secondary">
            {lifecycleStage === 'waiting_room'
              ? labels.waitingRoomRole
              : lifecycleStage === 'new_in_town'
                ? labels.newcomerRole
                : 'Graduated Member'}
          </span>
        </div>

        <div className="grid grid-cols-3 divide-x divide-line rounded-xl border border-line overflow-hidden text-center text-xs">
          {[
            { key: 'waiting_room', label: `1. ${labels.waitingRoomRole}` },
            { key: 'new_in_town', label: `2. ${labels.newcomerRole}` },
            { key: 'graduated', label: '3. Graduated' },
          ].map((step) => {
            const active = lifecycleStage === step.key;
            const completed =
              (step.key === 'waiting_room' && lifecycleStage !== 'waiting_room') ||
              (step.key === 'new_in_town' && lifecycleStage === 'graduated');
            return (
              <div
                key={step.key}
                className={`px-2 py-2 ${
                  active
                    ? 'bg-accent-soft text-accent-ink font-semibold'
                    : completed
                      ? 'bg-sage-bg text-sage-ink font-medium'
                      : 'bg-card text-ink-muted font-medium'
                }`}
              >
                {step.label}
              </div>
            );
          })}
        </div>

        <div className="flex flex-wrap gap-2">
          {!dossier.is_approved && (
            <button
              type="button"
              onClick={() => setShowApprove((v) => !v)}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-bg hover:opacity-90 text-sage-ink border border-sage-border"
            >
              <CheckCircleIcon className="h-4 w-4" aria-hidden="true" />
              Approve Member
            </button>
          )}
          {dossier.is_approved && dossier.is_new_in_town && perms.can_graduate && (
            <button
              type="button"
              onClick={() => setShowGraduate((v) => !v)}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-sage-bg hover:opacity-90 text-sage-ink border border-sage-border"
            >
              <AcademicCapIcon className="h-4 w-4" aria-hidden="true" />
              Graduate Member
            </button>
          )}
          {dossier.is_approved && !dossier.is_new_in_town && perms.can_graduate && (
            <button
              type="button"
              disabled={busy}
              onClick={() => setConfirmUngrad(true)}
              className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-ochre-bg hover:opacity-90 text-ochre-ink border border-ochre-border disabled:opacity-50"
            >
              Return to {labels.newcomerRole}
            </button>
          )}
        </div>

        {showApprove && !dossier.is_approved && (
          <form onSubmit={handleApprove} className="space-y-2.5 pt-3 border-t border-line">
            <p className="text-xs text-ink-muted">
              Optionally add pronouns now so hourly checks do not return them to the waiting room.
            </p>
            <input
              type="text"
              aria-label="Member pronouns"
              maxLength={28}
              value={pronouns}
              onChange={(e) => setPronouns(e.target.value)}
              placeholder="Pronouns (optional, e.g. she/her, none)"
              className="w-full rounded-lg bg-card border border-line px-3 py-1.5 text-sm text-ink placeholder:text-ink-muted"
            />
            <input
              type="text"
              aria-label="Preferred nickname"
              maxLength={24}
              value={preferredName}
              onChange={(e) => setPreferredName(e.target.value)}
              placeholder="Shorter preferred name (optional)"
              className="w-full rounded-lg bg-card border border-line px-3 py-1.5 text-sm text-ink placeholder:text-ink-muted"
            />
            <div className="flex gap-2">
              <button
                type="submit"
                disabled={busy}
                className="wlm-pressable flex-1 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
              >
                {busy ? 'Approving...' : 'Confirm Approval'}
              </button>
              <button
                type="button"
                onClick={() => setShowApprove(false)}
                className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-medium bg-card hover:bg-hover border border-line text-ink-secondary"
              >
                Cancel
              </button>
            </div>
          </form>
        )}

        {showGraduate && dossier.is_new_in_town && (
          <form onSubmit={handleGraduate} className="space-y-2.5 pt-3 border-t border-line">
            <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
              <input
                type="checkbox"
                checked={gradAnnounce}
                onChange={(e) => setGradAnnounce(e.target.checked)}
                className="rounded border-line-strong bg-card accent-sage-fill"
              />
              Post a graduation celebration card in Discord
            </label>
            {gradAnnounce && (
              <select
                value={gradChannelId}
                onChange={(e) => setGradChannelId(e.target.value)}
                aria-label="Celebration channel"
                className="w-full rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink"
              >
                <option value="">Default celebration / welcome report channel</option>
                {textChannels.map((ch) => (
                  <option key={ch.id} value={ch.id}>
                    #{ch.name}
                  </option>
                ))}
              </select>
            )}
            <div className="flex gap-2">
              <button
                type="submit"
                disabled={busy}
                className="wlm-pressable flex-1 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-50"
              >
                {busy ? 'Graduating...' : 'Confirm Graduation'}
              </button>
              <button
                type="button"
                onClick={() => setShowGraduate(false)}
                className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-medium bg-card hover:bg-hover border border-line text-ink-secondary"
              >
                Cancel
              </button>
            </div>
          </form>
        )}
      </section>

      {/* Staff & Role Promotions (Admin) */}
      {(promotionTargets.length > 0 || perms.can_promote_staff) && (
        <section className="rounded-xl bg-inset/45 border border-line p-4 space-y-3">
          <div className="flex items-center justify-between gap-2">
            <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
              Staff &amp; Role Promotions
            </h3>
            <span className="font-mono text-[10px] uppercase tracking-[0.06em] px-2 py-0.5 rounded-full bg-accent-soft text-accent-ink border border-accent-border">
              Admin only
            </span>
          </div>

          {promotionTargets.length > 0 && (
            <div className="rounded-xl border border-line divide-y divide-line bg-card overflow-hidden">
              {promotionTargets.map((pt) => (
                <div
                  key={pt.role_id}
                  className="flex items-center justify-between gap-2 px-3 py-2.5"
                >
                  <div className="flex items-center gap-2 min-w-0">
                    <span
                      className="h-2.5 w-2.5 rounded-full shrink-0"
                      style={{ backgroundColor: roleColorHex(pt.color) }}
                    />
                    <div className="min-w-0">
                      <p className="text-sm font-medium text-ink truncate">@{pt.role_name}</p>
                      <p className="text-[11px] text-ink-muted">
                        {STAFF_TAG_LABELS[pt.staff_tag] || 'Staff Role'}
                        {pt.has_role ? ' · Currently Assigned' : ''}
                      </p>
                    </div>
                  </div>
                  {pt.allowed ? (
                    <button
                      type="button"
                      onClick={() => {
                        setPromoTarget({
                          roleId: pt.role_id,
                          roleName: pt.role_name,
                          direction: pt.has_role ? 'demote' : 'promote',
                        });
                        setPromoDm(!pt.has_role);
                        setPromoAnnounce(false);
                        setPromoReason('');
                      }}
                      className={`wlm-pressable inline-flex items-center gap-1 px-2.5 py-1 rounded-lg text-xs font-semibold border shrink-0 ${
                        pt.has_role
                          ? 'bg-ochre-bg hover:opacity-90 text-ochre-ink border-ochre-border'
                          : 'bg-sage-bg hover:opacity-90 text-sage-ink border-sage-border'
                      }`}
                    >
                      {pt.has_role ? (
                        <>
                          <ArrowDownCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Demote
                        </>
                      ) : (
                        <>
                          <ArrowUpCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                          Promote
                        </>
                      )}
                    </button>
                  ) : (
                    <span
                      title={pt.disabled_reason || 'Unavailable'}
                      className="inline-flex items-center gap-1 text-[11px] text-ink-muted shrink-0"
                    >
                      <LockClosedIcon className="h-3.5 w-3.5" aria-hidden="true" />
                      Locked
                    </span>
                  )}
                </div>
              ))}
            </div>
          )}

          {perms.can_promote_staff && customPromotableRoles.length > 0 && (
            <div className="flex gap-2 pt-1">
              <select
                value={customPromoRoleId}
                onChange={(e) => setCustomPromoRoleId(e.target.value)}
                aria-label="Promote to another server role"
                className="flex-1 rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink"
              >
                <option value="">Promote to another server role...</option>
                {customPromotableRoles.map((r) => (
                  <option key={r.id} value={r.id}>
                    @{r.name}
                  </option>
                ))}
              </select>
              <button
                type="button"
                disabled={!customPromoRoleId}
                onClick={() => {
                  const chosen = customPromotableRoles.find((r) => r.id === customPromoRoleId);
                  if (!chosen) return;
                  setPromoTarget({ roleId: chosen.id, roleName: chosen.name, direction: 'promote' });
                  setPromoDm(true);
                  setPromoAnnounce(false);
                  setPromoReason('');
                  setCustomPromoRoleId('');
                }}
                className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-40"
              >
                Promote
              </button>
            </div>
          )}

          {promoTarget && (
            <form
              onSubmit={handleSubmitPromote}
              className="rounded-xl bg-card border border-accent-border p-3.5 space-y-2.5"
            >
              <div className="flex items-center justify-between gap-2">
                <p className="text-xs font-semibold text-ink">
                  {promoTarget.direction === 'promote'
                    ? `Promote ${displayName} to @${promoTarget.roleName}`
                    : `Remove @${promoTarget.roleName} from ${displayName}`}
                </p>
                <button
                  type="button"
                  onClick={() => setPromoTarget(null)}
                  className="text-xs text-ink-muted hover:text-ink"
                >
                  Cancel
                </button>
              </div>
              <input
                type="text"
                aria-label="Promotion or demotion reason"
                maxLength={300}
                value={promoReason}
                onChange={(e) => setPromoReason(e.target.value)}
                placeholder="Optional note / reason (recorded in mod log)"
                className="w-full rounded-lg bg-inset border border-line px-3 py-1.5 text-xs text-ink placeholder:text-ink-muted"
              />
              {promoTarget.direction === 'promote' && (
                <>
                  <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                    <input
                      type="checkbox"
                      checked={promoDm}
                      onChange={(e) => setPromoDm(e.target.checked)}
                      className="rounded border-line-strong bg-card accent-sage-fill"
                    />
                    Send a congratulatory DM to this member
                  </label>
                  <label className="flex items-center gap-2 text-xs text-ink-secondary cursor-pointer">
                    <input
                      type="checkbox"
                      checked={promoAnnounce}
                      onChange={(e) => setPromoAnnounce(e.target.checked)}
                      className="rounded border-line-strong bg-card accent-accent"
                    />
                    Announce promotion in a Discord channel
                  </label>
                  {promoAnnounce && (
                    <select
                      aria-label="Promotion announcement channel"
                      required
                      value={promoChannelId}
                      onChange={(e) => setPromoChannelId(e.target.value)}
                      className="w-full rounded-lg bg-inset border border-line px-3 py-1.5 text-xs text-ink"
                    >
                      <option value="">Select announcement channel...</option>
                      {textChannels.map((ch) => (
                        <option key={ch.id} value={ch.id}>
                          #{ch.name}
                        </option>
                      ))}
                    </select>
                  )}
                </>
              )}
              <button
                type="submit"
                disabled={busy || (promoTarget.direction === 'promote' && promoAnnounce && !promoChannelId)}
                className={`wlm-pressable w-full py-1.5 rounded-lg text-xs font-semibold text-on-accent hover:opacity-90 disabled:opacity-50 ${
                  promoTarget.direction === 'promote' ? 'bg-sage-fill' : 'bg-ochre-fill'
                }`}
              >
                {busy
                  ? 'Updating...'
                  : promoTarget.direction === 'promote'
                    ? `Confirm Promotion to @${promoTarget.roleName}`
                    : `Confirm Demotion from @${promoTarget.roleName}`}
              </button>
            </form>
          )}
        </section>
      )}

      {/* Server Role Editor */}
      <section className="rounded-xl bg-inset/45 border border-line p-4 space-y-3">
        <div className="flex items-center justify-between gap-2">
          <h3 className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
            Manage Server Roles (
            <span className="tabular-nums">{manageableRoles.filter((r) => r.assigned).length}</span>{' '}
            assigned)
          </h3>
          {!perms.can_manage_roles && (
            <span className="text-[11px] font-medium text-ochre-ink">
              Read-only (needs Manage Roles)
            </span>
          )}
        </div>

        <div className="relative">
          <MagnifyingGlassIcon
            className="h-4 w-4 text-ink-muted absolute left-3 top-2"
            aria-hidden="true"
          />
          <input
            type="text"
            value={roleSearch}
            onChange={(e) => setRoleSearch(e.target.value)}
            placeholder="Filter server roles..."
            aria-label="Filter server roles"
            className="w-full pl-9 pr-3 py-1.5 rounded-lg bg-card border border-line text-xs text-ink placeholder:text-ink-muted"
          />
        </div>

        <div className="max-h-64 overflow-y-auto rounded-xl border border-line divide-y divide-line bg-card">
          {filteredRoles.map((r) => {
            const effectiveAssigned = r.assigned ? !pendingRemoves.has(r.id) : pendingAdds.has(r.id);
            const isPendingAdd = pendingAdds.has(r.id);
            const isPendingRemove = pendingRemoves.has(r.id);
            return (
              <label
                key={r.id}
                title={r.disabled_reason || undefined}
                className={`flex items-center justify-between gap-2 px-3 py-2 text-xs transition-colors ${
                  r.can_toggle
                    ? 'cursor-pointer hover:bg-hover/60'
                    : 'opacity-55 cursor-not-allowed'
                } ${
                  isPendingAdd
                    ? 'bg-sage-bg/70'
                    : isPendingRemove
                      ? 'bg-clay-bg/70'
                      : effectiveAssigned
                        ? 'bg-inset/50'
                        : 'bg-card'
                }`}
              >
                <div className="flex items-center gap-2 min-w-0">
                  <input
                    type="checkbox"
                    disabled={!r.can_toggle}
                    checked={effectiveAssigned}
                    onChange={() => toggleRole(r)}
                    className="rounded border-line-strong bg-card accent-accent shrink-0"
                  />
                  <span
                    className="h-2 w-2 rounded-full shrink-0"
                    style={{ backgroundColor: roleColorHex(r.color) }}
                  />
                  <span className="text-ink truncate">{r.name}</span>
                  {r.is_privileged && (
                    <span className="inline-flex items-center gap-0.5 px-1.5 py-0.5 rounded bg-accent-soft text-accent-ink border border-accent-border text-[10px] font-medium shrink-0">
                      <ShieldCheckIcon className="h-3 w-3" aria-hidden="true" />
                      Staff
                    </span>
                  )}
                </div>
                <div className="flex items-center gap-1.5 shrink-0">
                  {isPendingAdd && (
                    <span className="font-mono text-[10px] font-semibold text-sage-ink">+Adding</span>
                  )}
                  {isPendingRemove && (
                    <span className="font-mono text-[10px] font-semibold text-clay-ink">
                      -Removing
                    </span>
                  )}
                  {!r.can_toggle && (
                    <LockClosedIcon className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
                  )}
                </div>
              </label>
            );
          })}
          {filteredRoles.length === 0 && (
            <p className="text-xs text-ink-muted text-center py-4">No roles matched that filter.</p>
          )}
        </div>

        {(pendingAdds.size > 0 || pendingRemoves.size > 0) && (
          <form onSubmit={handleApplyRoles} className="pt-3 border-t border-line space-y-2">
            <div className="flex items-center justify-between text-xs">
              <span className="text-ink-secondary">
                Pending:{' '}
                {pendingAdds.size > 0 && (
                  <strong className="font-mono tabular-nums text-sage-ink">
                    +{pendingAdds.size} add{' '}
                  </strong>
                )}
                {pendingRemoves.size > 0 && (
                  <strong className="font-mono tabular-nums text-clay-ink">
                    -{pendingRemoves.size} remove
                  </strong>
                )}
              </span>
              <button
                type="button"
                onClick={resetRoleDiff}
                className="text-ink-muted hover:text-ink underline"
              >
                Reset
              </button>
            </div>
            <input
              type="text"
              aria-label="Role change audit reason"
              maxLength={300}
              value={roleReason}
              onChange={(e) => setRoleReason(e.target.value)}
              placeholder="Optional reason for audit log..."
              className="w-full rounded-lg bg-card border border-line px-3 py-1.5 text-xs text-ink placeholder:text-ink-muted"
            />
            <button
              type="submit"
              disabled={busy}
              className="wlm-pressable w-full py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
            >
              {busy ? 'Applying Role Changes...' : 'Apply Role Changes'}
            </button>
          </form>
        )}
      </section>

      <ConfirmDialog
        open={confirmUngrad}
        variant="warning"
        title={`Return ${displayName} to ${labels.newcomerRole}?`}
        description={`Re-adds the ${labels.newcomerRole} role so ${labels.welcomeTeamRole} can keep welcoming them.`}
        confirmLabel={`Return to ${labels.newcomerRole}`}
        busy={busy}
        onConfirm={handleUngraduate}
        onCancel={() => setConfirmUngrad(false)}
      />
    </div>
  );
}
