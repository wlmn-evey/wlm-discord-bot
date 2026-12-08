import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { AnimatePresence, motion } from 'motion/react';
import {
  PlusIcon,
  ShieldCheckIcon,
  TrashIcon,
  UserCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, guildPath, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { actionBadgeClasses, formatNumber, humanizeAction, roleColorHex } from '../utils/format';
import { handleRovingKeyDown } from '../utils/a11y';
import TimeDisplay from './TimeDisplay';
import ConfirmDialog from './ConfirmDialog';
import { SkeletonLine } from './Skeleton';
import { useModalEscape } from './modalStack';
import { useFocusTrap } from '../hooks/useFocusTrap';
import ModalPortal from './ModalPortal';
import { DossierRolesTab } from './dossier/DossierRolesTab';
import { DossierTomatoXpTab } from './dossier/DossierTomatoXpTab';
import { DossierModerationTab } from './dossier/DossierModerationTab';

const DOSSIER_TABS = [
  { id: 'overview', label: 'Overview' },
  { id: 'roles', label: 'Roles' },
  { id: 'tomato', label: 'Tomato & XP' },
  { id: 'moderation', label: 'Moderation' },
];

const DRAWER_SPRING = { type: 'spring', stiffness: 420, damping: 38, mass: 0.85 };
const TAB_SPRING = { type: 'spring', stiffness: 520, damping: 38, mass: 0.7 };

function MemberDossierDrawer({ user, activeGuild = null }) {
  const { target, closeDossier, notifyMutation } = useDossier();
  const { getRole, guildId } = useGuildMetadata();
  const toast = useToast();
  const navigate = useNavigate();

  const [dossier, setDossier] = useState(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState(null);
  const [activeTab, setActiveTab] = useState('overview');
  const [noteText, setNoteText] = useState('');
  const [savingNote, setSavingNote] = useState(false);
  const [deleteNoteTarget, setDeleteNoteTarget] = useState(null);
  const [deletingNote, setDeletingNote] = useState(false);
  const [resolvingWarnId, setResolvingWarnId] = useState(null);
  const drawerRef = useRef(null);
  const tabRefs = useRef([]);
  const tabPrefix = useId();
  const dossierGuard = useAbortableRequest();
  const activeUserIdRef = useRef(target?.userId || null);
  const inFlightNoteRef = useRef(false);
  const inFlightDeleteRef = useRef(false);
  const inFlightResolveRef = useRef(false);

  activeUserIdRef.current = target?.userId || null;

  const canModerate = Boolean(
    user?.capabilities && (user.capabilities.is_admin || user.capabilities.is_moderator)
  );

  const loadDossier = useCallback(
    async (userId, { silent = false } = {}) => {
      if (!userId || !canModerate) return;
      const { signal, isCurrent } = dossierGuard.begin();
      try {
        if (!silent) {
          setLoading(true);
          setError(null);
        }
        const data = await apiFetch(`/api/members/${encodeURIComponent(userId)}`, { signal });
        if (!isCurrent()) return;
        setDossier(data);
        setError(null);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        if (silent) {
          toast.error(`Couldn't refresh dossier: ${err.message}`);
        } else {
          setError(err.message);
        }
      } finally {
        if (isCurrent() && !silent) {
          setLoading(false);
        }
      }
    },
    [canModerate, toast, dossierGuard]
  );

  useEffect(() => {
    setActiveTab('overview');
    setNoteText('');
    setDeleteNoteTarget(null);
    setResolvingWarnId(null);
    setDossier(null);
    setError(null);
    if (target?.userId && canModerate) {
      loadDossier(target.userId);
    } else {
      dossierGuard.abort();
    }
    return () => {
      dossierGuard.abort();
    };
  }, [target?.userId, canModerate, loadDossier, dossierGuard]);

  const isOpen = Boolean(target && canModerate);
  useFocusTrap(drawerRef, isOpen);
  useModalEscape(isOpen, closeDossier, false);

  const displayName =
    dossier?.member?.display_name || target?.fallbackName || (target ? `Member ${target.userId}` : 'Member');
  const isTimedOut = Boolean(dossier?.member?.communication_disabled_until);
  const isBanned = Boolean(dossier?.ban_info?.banned);
  const isSplatted = Boolean(dossier?.tomato?.splatted_until);

  const refreshAfterAction = (expectedUserId = target?.userId) => {
    notifyMutation();
    if (!expectedUserId || activeUserIdRef.current !== expectedUserId) return;
    loadDossier(expectedUserId, { silent: true });
  };

  const handleAddNote = async (e) => {
    e.preventDefault();
    const submittedUserId = target?.userId;
    const trimmed = noteText.trim();
    if (inFlightNoteRef.current || savingNote || !trimmed || !submittedUserId) return;
    inFlightNoteRef.current = true;
    try {
      setSavingNote(true);
      await apiFetch(`/api/members/${encodeURIComponent(submittedUserId)}/notes`, {
        method: 'POST',
        body: JSON.stringify({ content: trimmed }),
      });
      if (activeUserIdRef.current === submittedUserId) {
        setNoteText('');
      }
      toast.success('Added private staff note.');
      refreshAfterAction(submittedUserId);
    } catch (err) {
      toast.error(err.message);
    } finally {
      inFlightNoteRef.current = false;
      setSavingNote(false);
    }
  };

  const handleDeleteNote = async () => {
    const submittedUserId = target?.userId;
    const targetNote = deleteNoteTarget;
    if (inFlightDeleteRef.current || deletingNote || !targetNote || !submittedUserId) return;
    inFlightDeleteRef.current = true;
    try {
      setDeletingNote(true);
      await apiFetch(
        `/api/members/${encodeURIComponent(submittedUserId)}/notes/${targetNote.id}`,
        { method: 'DELETE' }
      );
      toast.success(`Deleted staff note #${targetNote.id} and recorded it in the moderation log.`);
      if (activeUserIdRef.current === submittedUserId) {
        setDeleteNoteTarget(null);
      }
      refreshAfterAction(submittedUserId);
    } catch (err) {
      toast.error(err.message);
    } finally {
      inFlightDeleteRef.current = false;
      setDeletingNote(false);
    }
  };

  const handleQuickResolveWarn = async (warnId) => {
    const submittedUserId = target?.userId;
    if (inFlightResolveRef.current || resolvingWarnId !== null || !submittedUserId) return;
    inFlightResolveRef.current = true;
    try {
      setResolvingWarnId(warnId);
      await apiFetch(`/api/flags/${warnId}/resolve`, {
        method: 'POST',
        body: JSON.stringify({}),
      });
      toast.success(`Resolved warning #${warnId}.`);
      refreshAfterAction(submittedUserId);
    } catch (err) {
      toast.error(err.message);
    } finally {
      inFlightResolveRef.current = false;
      setResolvingWarnId(null);
    }
  };

  return (
    <>
      <ModalPortal>
        <AnimatePresence>
          {isOpen && (
          <div
            className="fixed inset-0 z-50 flex justify-end"
            role="dialog"
            aria-modal="true"
            aria-label={`Staff dossier for ${displayName}`}
          >
            <motion.div
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.2 }}
              className="fixed inset-0 backdrop-blur-[2px]"
              style={{ backgroundColor: 'var(--scrim)' }}
              onClick={closeDossier}
              aria-hidden="true"
            />
            <motion.div
              ref={drawerRef}
              tabIndex={-1}
              initial={{ x: '100%' }}
              animate={{ x: 0 }}
              exit={{ x: '100%' }}
              transition={DRAWER_SPRING}
              className="relative z-10 w-full max-w-xl bg-card border-l border-line shadow-2xl h-full flex flex-col overflow-hidden focus:outline-none"
            >
              {/* Header */}
              <div className="px-6 pt-4 pb-3.5 bg-rail border-b border-line space-y-3.5">
                <div className="flex items-start justify-between gap-3">
                  <div className="flex items-center gap-3 min-w-0">
                    {dossier?.member?.avatar_url ? (
                      <img
                        src={dossier.member.avatar_url}
                        alt={displayName}
                        className="h-12 w-12 rounded-full border border-line shrink-0 object-cover"
                      />
                    ) : (
                      <UserCircleIcon className="h-12 w-12 text-ink-muted shrink-0" />
                    )}
                    <div className="min-w-0">
                      <h2 className="font-display text-lg font-bold text-ink truncate">{displayName}</h2>
                      <div className="flex flex-wrap items-center gap-1.5 text-xs text-ink-muted mt-0.5">
                        {dossier?.member?.username && <span>@{dossier.member.username}</span>}
                        {!loading && dossier && (
                          <span
                            className={`px-2 py-0.5 rounded-full font-medium border ${
                              dossier.in_guild
                                ? 'bg-sage-bg text-sage-ink border-sage-border'
                                : isBanned
                                  ? 'bg-clay-bg text-clay-ink border-clay-border'
                                  : 'bg-inset text-ink-secondary border-line'
                            }`}
                          >
                            {dossier.in_guild ? 'In Server' : isBanned ? 'Banned' : 'Not in Server'}
                          </span>
                        )}
                        {dossier?.is_new_in_town && (
                          <span className="px-2 py-0.5 rounded-full font-medium bg-sage-bg text-sage-ink border border-sage-border">
                            New In Town
                          </span>
                        )}
                        {isTimedOut && (
                          <span className="px-2 py-0.5 rounded-full font-medium bg-ochre-bg text-ochre-ink border border-ochre-border">
                            Timed Out
                          </span>
                        )}
                        {isSplatted && (
                          <span className="px-2 py-0.5 rounded-full font-medium bg-clay-bg text-clay-ink border border-clay-border">
                            Splatted
                          </span>
                        )}
                      </div>
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={closeDossier}
                    className="wlm-pressable inline-flex items-center justify-center min-h-[40px] min-w-[40px] text-ink-muted hover:text-ink p-2 rounded-lg hover:bg-hover"
                    aria-label="Close member dossier"
                  >
                    <XMarkIcon className="h-5 w-5" aria-hidden="true" />
                  </button>
                </div>

                {/* Spring Shared-Element Segmented Tab Bar */}
                {dossier && (
                  <div
                    className="relative grid grid-cols-4 rounded-xl bg-inset border border-line p-1"
                    role="tablist"
                    aria-label="Dossier sections"
                  >
                    {DOSSIER_TABS.map((t, idx) => {
                      const selected = activeTab === t.id;
                      return (
                        <button
                          key={t.id}
                          id={`${tabPrefix}-tab-${t.id}`}
                          ref={(el) => {
                            tabRefs.current[idx] = el;
                          }}
                          type="button"
                          role="tab"
                          aria-selected={selected}
                          aria-controls={`${tabPrefix}-panel-${t.id}`}
                          tabIndex={selected ? 0 : -1}
                          onKeyDown={(e) =>
                            handleRovingKeyDown(
                              e,
                              DOSSIER_TABS,
                              idx,
                              (next) => setActiveTab(next.id),
                              tabRefs
                            )
                          }
                          onClick={() => setActiveTab(t.id)}
                          className={`relative px-2 py-1.5 rounded-lg text-xs font-semibold truncate transition-colors ${
                            selected ? 'text-on-accent' : 'text-ink-secondary hover:text-ink'
                          }`}
                        >
                          {selected && (
                            <motion.span
                              layoutId="wlm-dossier-tab-pill"
                              transition={TAB_SPRING}
                              className="absolute inset-0 rounded-lg bg-accent shadow-xs"
                              aria-hidden="true"
                            />
                          )}
                          <span className="relative z-10">{t.label}</span>
                        </button>
                      );
                    })}
                  </div>
                )}
              </div>

              {/* Body */}
              <div className="flex-1 overflow-y-auto p-6 space-y-6">
                {loading && !dossier ? (
                  <div className="space-y-4">
                    <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
                      <SkeletonLine className="h-20 rounded-xl" />
                      <SkeletonLine className="h-20 rounded-xl" />
                      <SkeletonLine className="h-20 rounded-xl" />
                      <SkeletonLine className="h-20 rounded-xl" />
                    </div>
                    <SkeletonLine className="h-28 rounded-xl" />
                    <SkeletonLine className="h-28 rounded-xl" />
                  </div>
                ) : error && !dossier ? (
                  <div className="rounded-xl bg-clay-bg border border-clay-border p-4 text-sm text-clay-ink flex flex-wrap items-center justify-between gap-3">
                    <span>Could not load this member&apos;s dossier: {error}</span>
                    <button
                      type="button"
                      onClick={() => loadDossier(target.userId)}
                      className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-clay-fill text-on-accent"
                    >
                      Retry
                    </button>
                  </div>
                ) : dossier ? (
                  <motion.div
                    key={activeTab}
                    id={`${tabPrefix}-panel-${activeTab}`}
                    role="tabpanel"
                    aria-labelledby={`${tabPrefix}-tab-${activeTab}`}
                    initial={{ opacity: 0, y: 6 }}
                    animate={{ opacity: 1, y: 0 }}
                    transition={{ duration: 0.2, ease: [0.16, 1, 0.3, 1] }}
                    className="space-y-6"
                  >
                {activeTab === 'overview' && (
                  <>
                    <div className="grid grid-cols-2 sm:grid-cols-4 gap-2.5">
                      <div className="wlm-inset p-3">
                        <p className="text-[11px] uppercase tracking-wider text-ink-muted">Level &amp; XP</p>
                        <p className="text-base font-bold text-ink mt-0.5 tabular-nums">
                          Lv {dossier.level}
                        </p>
                        <p className="text-[11px] text-ink-muted truncate tabular-nums">
                          {formatNumber(dossier.xp)} XP{dossier.rank ? ` · #${dossier.rank}` : ''}
                        </p>
                      </div>
                      <div className="wlm-inset p-3">
                        <p className="text-[11px] uppercase tracking-wider text-ink-muted">Activity</p>
                        <p className="text-base font-bold text-ink mt-0.5 tabular-nums">
                          {formatNumber(dossier.message_count)}
                        </p>
                        <p className="text-[11px] text-ink-muted">messages</p>
                      </div>
                      <div className="wlm-inset p-3">
                        <p className="text-[11px] uppercase tracking-wider text-ink-muted">Warnings</p>
                        <p className="text-base font-bold text-ink mt-0.5 tabular-nums">
                          {dossier.warnings.filter((w) => w.is_active).length} active
                        </p>
                        <p className="text-[11px] text-ink-muted tabular-nums">
                          {dossier.warnings.length} total
                        </p>
                      </div>
                      <div className="wlm-inset p-3">
                        <p className="text-[11px] uppercase tracking-wider text-ink-muted">Tomato Coins</p>
                        <p className="text-base font-bold text-ochre-ink mt-0.5 tabular-nums">
                          {formatNumber(dossier.tomato?.coins ?? 0)}c
                        </p>
                        <button
                          type="button"
                          onClick={() => setActiveTab('tomato')}
                          className="text-[11px] text-accent-ink hover:underline font-medium"
                        >
                          Manage bag →
                        </button>
                      </div>
                    </div>

                    {dossier.in_guild && (
                      <div>
                        <div className="flex items-center justify-between gap-2 mb-2">
                          <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                            Server Roles
                          </h3>
                          <div className="flex items-center gap-3">
                            <button
                              type="button"
                              onClick={() => setActiveTab('roles')}
                              className="text-xs font-medium text-sage-ink hover:underline"
                            >
                              Edit / Promote →
                            </button>
                            <button
                              type="button"
                              onClick={() => {
                                const uid = target.userId;
                                closeDossier();
                                navigate(
                                  guildPath(
                                    guildId,
                                    `/roles-permissions?user=${encodeURIComponent(uid)}`
                                  )
                                );
                              }}
                              className="inline-flex items-center gap-1 text-xs font-medium text-accent-ink hover:underline"
                            >
                              <ShieldCheckIcon className="h-3.5 w-3.5" />
                              Debug Perms →
                            </button>
                          </div>
                        </div>
                        {dossier.member?.role_ids?.length > 0 ? (
                          <div className="flex flex-wrap gap-1.5">
                            {dossier.member.role_ids.map((rid) => {
                              const role = getRole(rid);
                              const hex = roleColorHex(role?.color);
                              return (
                                <span
                                  key={rid}
                                  className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs bg-inset border border-line text-ink-secondary"
                                >
                                  <span
                                    className="h-2 w-2 rounded-full shrink-0"
                                    style={{ backgroundColor: hex }}
                                  />
                                  {role ? role.name : 'Role'}
                                </span>
                              );
                            })}
                          </div>
                        ) : (
                          <p className="text-xs text-ink-muted italic">
                            No assigned roles (@everyone only)
                          </p>
                        )}
                      </div>
                    )}

                    {dossier.community_profile && (
                      <section className="rounded-xl bg-accent-soft/50 border border-accent-border p-3.5 space-y-2 text-xs">
                        <div className="flex items-center justify-between gap-2">
                          <h3 className="font-semibold uppercase tracking-wider text-accent-ink">
                            Community Profile
                          </h3>
                          {dossier.community_profile.pronouns && (
                            <span className="px-2 py-0.5 rounded-full bg-card text-accent-ink border border-accent-border font-medium">
                              {dossier.community_profile.pronouns}
                            </span>
                          )}
                        </div>
                        <div className="grid grid-cols-2 gap-2 text-ink-secondary">
                          <div>
                            <span className="text-ink-muted">Name:</span>{' '}
                            <span className="text-ink font-medium">
                              {dossier.community_profile.display_name}
                            </span>
                          </div>
                          {dossier.community_profile.birthday_month &&
                            dossier.community_profile.birthday_day && (
                              <div>
                                <span className="text-ink-muted">Birthday:</span>{' '}
                                <span className="text-ochre-ink font-medium tabular-nums">
                                  {String(dossier.community_profile.birthday_month).padStart(
                                    2,
                                    '0'
                                  )}
                                  /
                                  {String(dossier.community_profile.birthday_day).padStart(2, '0')}
                                </span>
                              </div>
                            )}
                          {dossier.community_profile.location && (
                            <div>
                              <span className="text-ink-muted">Location:</span>{' '}
                              {dossier.community_profile.location}
                            </div>
                          )}
                          {dossier.community_profile.timezone && (
                            <div>
                              <span className="text-ink-muted">Timezone:</span>{' '}
                              <code>{dossier.community_profile.timezone}</code>
                            </div>
                          )}
                        </div>
                        {dossier.community_profile.bio && (
                          <p className="text-ink-secondary pt-1.5 border-t border-line whitespace-pre-wrap break-words">
                            {dossier.community_profile.bio}
                          </p>
                        )}
                      </section>
                    )}

                    <section>
                      <div className="flex items-center justify-between mb-2">
                        <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted">
                          Private Staff Notes ({dossier.notes.length})
                        </h3>
                        <span className="text-[11px] text-ink-muted">Never visible to members</span>
                      </div>
                      <form onSubmit={handleAddNote} className="flex gap-2 mb-3">
                        <input
                          type="text"
                          maxLength={450}
                          value={noteText}
                          onChange={(e) => setNoteText(e.target.value)}
                          aria-label="Add a private staff note"
                          placeholder="Add a private note for other moderators..."
                          className="flex-1 rounded-xl bg-inset border border-line px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
                        />
                        <button
                          type="submit"
                          disabled={savingNote || !noteText.trim()}
                          className="wlm-pressable inline-flex items-center gap-1 px-3.5 py-2 rounded-xl text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
                        >
                          <PlusIcon className="h-4 w-4" />
                          Add
                        </button>
                      </form>
                      {dossier.legacy_notes && (
                        <div className="mb-2 wlm-inset px-3 py-2 text-xs text-ink-secondary">
                          <span className="text-ink-muted uppercase font-semibold mr-2">Legacy Note:</span>
                          {dossier.legacy_notes}
                        </div>
                      )}
                      {dossier.notes.length === 0 ? (
                        <p className="text-xs text-ink-muted">No private staff notes yet.</p>
                      ) : (
                        <div className="space-y-2">
                          {dossier.notes.map((n) => (
                            <div
                              key={n.id}
                              className="wlm-inset p-3 flex items-start justify-between gap-2"
                            >
                              <div className="min-w-0">
                                <p className="text-sm text-ink break-words">{n.content}</p>
                                <p className="text-[11px] text-ink-muted mt-1">
                                  #{n.id} · By {n.author_name} · <TimeDisplay value={n.created_at} />
                                </p>
                              </div>
                              <button
                                type="button"
                                onClick={() => setDeleteNoteTarget(n)}
                                className="text-ink-muted hover:text-clay-ink p-1 rounded-lg hover:bg-hover shrink-0 transition-colors"
                                aria-label={`Delete staff note ${n.id}`}
                              >
                                <TrashIcon className="h-4 w-4" />
                              </button>
                            </div>
                          ))}
                        </div>
                      )}
                    </section>

                    <section>
                      <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted mb-2">
                        Warnings ({dossier.warnings.length})
                      </h3>
                      {dossier.warnings.length === 0 ? (
                        <p className="text-xs text-ink-muted">Clean record, with no warnings on file.</p>
                      ) : (
                        <div className="space-y-2">
                          {dossier.warnings.map((w) => (
                            <div key={w.id} className="wlm-inset p-3 space-y-1.5">
                              <div className="flex items-center justify-between gap-2">
                                <div className="flex items-center gap-2">
                                  <span
                                    className={`px-2 py-0.5 rounded-full text-[11px] font-semibold border ${
                                      w.warning_type === 'red'
                                        ? 'bg-clay-bg text-clay-ink border-clay-border'
                                        : 'bg-ochre-bg text-ochre-ink border-ochre-border'
                                    }`}
                                  >
                                    {w.warning_type === 'red' ? 'Red' : 'Yellow'} #{w.id}
                                  </span>
                                  <span className="text-xs text-ink-muted">
                                    {w.is_active ? 'Open' : 'Resolved'} · <TimeDisplay value={w.created_at} />
                                  </span>
                                </div>
                                {w.is_active && (
                                  <button
                                    type="button"
                                    disabled={resolvingWarnId !== null}
                                    onClick={() => handleQuickResolveWarn(w.id)}
                                    className="text-xs text-sage-ink hover:underline font-semibold disabled:opacity-50"
                                  >
                                    {resolvingWarnId === w.id ? 'Resolving...' : 'Resolve'}
                                  </button>
                                )}
                              </div>
                              <p className="text-sm text-ink">{w.reason}</p>
                              <p className="text-[11px] text-ink-muted">
                                Issued by {w.moderator_name}
                                {!w.is_active && w.resolved_by_name && ` · Resolved by ${w.resolved_by_name}`}
                                {w.resolution_note && ` (${w.resolution_note})`}
                              </p>
                            </div>
                          ))}
                        </div>
                      )}
                    </section>

                    <section>
                      <h3 className="text-xs font-semibold uppercase tracking-wider text-ink-muted mb-2">
                        Recent Activity History
                      </h3>
                      {dossier.recent_mod_logs.length === 0 ? (
                        <p className="text-xs text-ink-muted">No logged moderation events yet.</p>
                      ) : (
                        <div className="space-y-2">
                          {dossier.recent_mod_logs.slice(0, 12).map((log) => (
                            <div key={log.id} className="wlm-inset px-3 py-2 text-xs">
                              <div className="flex items-center justify-between gap-2">
                                <span
                                  className={`px-2 py-0.5 rounded-full font-medium ${actionBadgeClasses(log.action)}`}
                                >
                                  {humanizeAction(log.action)}
                                </span>
                                <TimeDisplay value={log.created_at} className="text-ink-muted" />
                              </div>
                              {log.reason && (
                                <p className="text-ink-secondary mt-1 break-words">{log.reason}</p>
                              )}
                              <p className="text-ink-muted mt-0.5">By {log.moderator_name}</p>
                            </div>
                          ))}
                        </div>
                      )}
                    </section>
                  </>
                )}

                {activeTab === 'roles' && (
                  <DossierRolesTab
                    key={`roles-${target.userId}`}
                    dossier={dossier}
                    userId={target.userId}
                    displayName={displayName}
                    onSuccess={refreshAfterAction}
                  />
                )}

                {activeTab === 'tomato' && (
                  <DossierTomatoXpTab
                    key={`tomato-${target.userId}`}
                    dossier={dossier}
                    userId={target.userId}
                    displayName={displayName}
                    activeGuild={activeGuild}
                    onSuccess={refreshAfterAction}
                  />
                )}

                {activeTab === 'moderation' && (
                  <DossierModerationTab
                    key={`mod-${target.userId}`}
                    dossier={dossier}
                    userId={target.userId}
                    displayName={displayName}
                    isTimedOut={isTimedOut}
                    onSuccess={refreshAfterAction}
                  />
                )}
                  </motion.div>
                ) : null}
              </div>
            </motion.div>
          </div>
        )}
        </AnimatePresence>
      </ModalPortal>

      <ConfirmDialog
        open={Boolean(deleteNoteTarget)}
        variant="danger"
        title={`Delete staff note #${deleteNoteTarget?.id}?`}
        description="The note will be removed from this member's dossier, and its original text will be archived in your moderation log."
        confirmLabel="Delete Note"
        busy={deletingNote}
        onConfirm={handleDeleteNote}
        onCancel={() => setDeleteNoteTarget(null)}
      />
    </>
  );
}

export default MemberDossierDrawer;
