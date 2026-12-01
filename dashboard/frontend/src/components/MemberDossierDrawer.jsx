import React, { useCallback, useEffect, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import {
  CheckCircleIcon,
  ClockIcon,
  ExclamationTriangleIcon,
  PlusIcon,
  ShieldCheckIcon,
  SparklesIcon,
  TrashIcon,
  UserCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch } from '../api';
import { useDossier } from '../context/DossierContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useToast } from '../context/ToastContext';
import { actionBadgeClasses, formatNumber, humanizeAction, roleColorHex } from '../utils/format';
import TimeDisplay from './TimeDisplay';
import ConfirmDialog from './ConfirmDialog';
import { DossierActionPanels } from './DossierActionPanels';

function MemberDossierDrawer({ user }) {
  const { target, closeDossier, notifyMutation } = useDossier();
  const { getRole } = useGuildMetadata();
  const toast = useToast();
  const navigate = useNavigate();

  const [dossier, setDossier] = useState(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState(null);
  const [noteText, setNoteText] = useState('');
  const [savingNote, setSavingNote] = useState(false);
  const [activeTool, setActiveTool] = useState(null);
  const [deleteNoteTarget, setDeleteNoteTarget] = useState(null);
  const [deletingNote, setDeletingNote] = useState(false);

  const canModerate = !user?.capabilities || user.capabilities.is_admin || user.capabilities.is_moderator;
  const isAdmin = !user?.capabilities || user.capabilities.is_admin;

  const loadDossier = useCallback(
    async (userId, isCancelled = () => false) => {
      if (!userId || !canModerate) return;
      try {
        setLoading(true);
        setError(null);
        const data = await apiFetch(`/api/members/${encodeURIComponent(userId)}`);
        if (!isCancelled()) {
          setDossier(data);
        }
      } catch (err) {
        if (!isCancelled()) {
          setError(err.message);
        }
      } finally {
        if (!isCancelled()) {
          setLoading(false);
        }
      }
    },
    [canModerate]
  );

  useEffect(() => {
    let cancelled = false;
    setActiveTool(null);
    setNoteText('');
    setDossier(null);
    setError(null);
    if (target?.userId && canModerate) {
      loadDossier(target.userId, () => cancelled);
    }
    return () => {
      cancelled = true;
    };
  }, [target?.userId, canModerate, loadDossier]);

  useEffect(() => {
    if (!target) return undefined;
    const onKey = (e) => {
      if (e.key === 'Escape' && !deleteNoteTarget) closeDossier();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [target, deleteNoteTarget, closeDossier]);

  if (!target || !canModerate) return null;

  const displayName =
    dossier?.member?.display_name || target.fallbackName || `Member ${target.userId}`;
  const isTimedOut = Boolean(dossier?.member?.communication_disabled_until);

  const handleAddNote = async (e) => {
    e.preventDefault();
    if (!noteText.trim()) return;
    try {
      setSavingNote(true);
      await apiFetch(`/api/members/${encodeURIComponent(target.userId)}/notes`, {
        method: 'POST',
        body: JSON.stringify({ content: noteText.trim() }),
      });
      setNoteText('');
      toast.success('Added private staff note.');
      await loadDossier(target.userId);
      notifyMutation();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setSavingNote(false);
    }
  };

  const handleDeleteNote = async () => {
    if (!deleteNoteTarget) return;
    try {
      setDeletingNote(true);
      await apiFetch(
        `/api/members/${encodeURIComponent(target.userId)}/notes/${deleteNoteTarget.id}`,
        { method: 'DELETE' }
      );
      toast.success(`Deleted staff note #${deleteNoteTarget.id} and recorded it in the moderation log.`);
      setDeleteNoteTarget(null);
      await loadDossier(target.userId);
      notifyMutation();
    } catch (err) {
      toast.error(err.message);
    } finally {
      setDeletingNote(false);
    }
  };

  const handleQuickResolveWarn = async (warnId) => {
    try {
      await apiFetch(`/api/flags/${warnId}/resolve`, {
        method: 'POST',
        body: JSON.stringify({}),
      });
      toast.success(`Resolved warning #${warnId}.`);
      await loadDossier(target.userId);
      notifyMutation();
    } catch (err) {
      toast.error(err.message);
    }
  };

  return (
    <>
      <div
        className="fixed inset-0 z-50 flex justify-end"
        role="dialog"
        aria-modal="true"
        aria-label={`Staff dossier for ${displayName}`}
      >
        <div
          className="fixed inset-0 bg-black/60 backdrop-blur-xs"
          onClick={closeDossier}
          aria-hidden="true"
        />
        <div className="relative z-10 w-full max-w-xl bg-gray-800 border-l border-gray-700 shadow-2xl h-full flex flex-col overflow-hidden">
          <div className="flex items-start justify-between gap-3 px-6 py-4 bg-gray-900/90 border-b border-gray-700">
            <div className="flex items-center gap-3 min-w-0">
              {dossier?.member?.avatar_url ? (
                <img
                  src={dossier.member.avatar_url}
                  alt={displayName}
                  className="h-12 w-12 rounded-full border border-gray-600 shrink-0"
                />
              ) : (
                <UserCircleIcon className="h-12 w-12 text-gray-500 shrink-0" />
              )}
              <div className="min-w-0">
                <h2 className="text-lg font-bold text-white truncate">{displayName}</h2>
                <div className="flex flex-wrap items-center gap-2 text-xs text-gray-400 mt-0.5">
                  {dossier?.member?.username && <span>@{dossier.member.username}</span>}
                  {!loading && dossier && (
                    <span
                      className={`px-2 py-0.5 rounded-full font-medium ${
                        dossier.in_guild
                          ? 'bg-emerald-900/60 text-emerald-300 border border-emerald-700/70'
                          : 'bg-gray-700 text-gray-300'
                      }`}
                    >
                      {dossier.in_guild ? 'In Server' : 'Not in Server'}
                    </span>
                  )}
                  {isTimedOut && (
                    <span className="px-2 py-0.5 rounded-full font-medium bg-orange-900/60 text-orange-200 border border-orange-600">
                      Timed Out
                    </span>
                  )}
                </div>
              </div>
            </div>
            <button
              type="button"
              onClick={closeDossier}
              className="text-gray-400 hover:text-white p-1.5 rounded-lg hover:bg-gray-800"
              aria-label="Close member dossier"
            >
              <XMarkIcon className="h-5 w-5" />
            </button>
          </div>

          <div className="flex-1 overflow-y-auto p-6 space-y-6">
            {loading && !dossier ? (
              <p className="text-sm text-gray-400 text-center py-10">Loading member dossier...</p>
            ) : error ? (
              <div className="rounded-lg bg-red-950/60 border border-red-700 p-4 text-sm text-red-200">
                Could not load this member&apos;s dossier: {error}
              </div>
            ) : dossier ? (
              <>
                <div className="grid grid-cols-3 gap-3">
                  <div className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-3">
                    <p className="text-[11px] uppercase tracking-wider text-gray-400">Level & XP</p>
                    <p className="text-lg font-bold text-white mt-0.5">Lv {dossier.level}</p>
                    <p className="text-xs text-gray-400">
                      {formatNumber(dossier.xp)} XP{dossier.rank ? ` · #${dossier.rank}` : ''}
                    </p>
                  </div>
                  <div className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-3">
                    <p className="text-[11px] uppercase tracking-wider text-gray-400">Activity</p>
                    <p className="text-lg font-bold text-white mt-0.5">
                      {formatNumber(dossier.message_count)}
                    </p>
                    <p className="text-xs text-gray-400">messages tracked</p>
                  </div>
                  <div className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-3">
                    <p className="text-[11px] uppercase tracking-wider text-gray-400">Warnings</p>
                    <p className="text-lg font-bold text-white mt-0.5">
                      {dossier.warnings.filter((w) => w.is_active).length} active
                    </p>
                    <p className="text-xs text-gray-400">{dossier.warnings.length} total</p>
                  </div>
                </div>

                {dossier.in_guild && (
                  <div>
                    <div className="flex items-center justify-between gap-2 mb-2">
                      <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-400">
                        Server Roles
                      </h3>
                      <button
                        type="button"
                        onClick={() => {
                          const uid = target.userId;
                          closeDossier();
                          navigate(`/roles-permissions?user=${encodeURIComponent(uid)}`);
                        }}
                        className="inline-flex items-center gap-1 text-xs font-medium text-indigo-300 hover:text-indigo-200 transition"
                      >
                        <ShieldCheckIcon className="h-3.5 w-3.5" />
                        Debug Permissions →
                      </button>
                    </div>
                    {dossier.member?.role_ids?.length > 0 ? (
                      <div className="flex flex-wrap gap-1.5">
                        {dossier.member.role_ids.map((rid) => {
                          const role = getRole(rid);
                          const hex = roleColorHex(role?.color);
                          return (
                            <span
                              key={rid}
                              className="inline-flex items-center gap-1.5 px-2.5 py-0.5 rounded-full text-xs bg-gray-900 border border-gray-700 text-gray-200"
                            >
                              <span
                                className="h-2 w-2 rounded-full shrink-0"
                                style={{ backgroundColor: hex }}
                              />
                              {role ? role.name : `Role`}
                            </span>
                          );
                        })}
                      </div>
                    ) : (
                      <p className="text-xs text-gray-500 italic">No assigned roles (@everyone only)</p>
                    )}
                  </div>
                )}

                <div className="flex flex-wrap gap-2">
                  <button
                    type="button"
                    onClick={() => setActiveTool(activeTool === 'warn' ? null : 'warn')}
                    className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-amber-600/20 hover:bg-amber-600/30 text-amber-200 border border-amber-600/60 transition"
                  >
                    <ExclamationTriangleIcon className="h-4 w-4" />
                    Issue Warning
                  </button>
                  {dossier.in_guild && (
                    <button
                      type="button"
                      onClick={() => setActiveTool(activeTool === 'timeout' ? null : 'timeout')}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-orange-600/20 hover:bg-orange-600/30 text-orange-200 border border-orange-600/60 transition"
                    >
                      <ClockIcon className="h-4 w-4" />
                      {isTimedOut ? 'Manage Timeout' : 'Time Out'}
                    </button>
                  )}
                  {dossier.in_guild && !dossier.is_approved && (
                    <button
                      type="button"
                      onClick={() => setActiveTool(activeTool === 'approve' ? null : 'approve')}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-emerald-600/20 hover:bg-emerald-600/30 text-emerald-200 border border-emerald-600/60 transition"
                    >
                      <CheckCircleIcon className="h-4 w-4" />
                      Approve Member
                    </button>
                  )}
                  {isAdmin && (
                    <button
                      type="button"
                      onClick={() => setActiveTool(activeTool === 'xp' ? null : 'xp')}
                      className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-indigo-600/20 hover:bg-indigo-600/30 text-indigo-200 border border-indigo-600/60 transition"
                    >
                      <SparklesIcon className="h-4 w-4" />
                      Adjust XP
                    </button>
                  )}
                </div>

                <DossierActionPanels
                  key={target.userId}
                  userId={target.userId}
                  displayName={displayName}
                  isApproved={dossier.is_approved}
                  isTimedOut={isTimedOut}
                  inGuild={dossier.in_guild}
                  isAdmin={isAdmin}
                  activeTool={activeTool}
                  onCloseTool={() => setActiveTool(null)}
                  onSuccess={() => {
                    loadDossier(target.userId);
                    notifyMutation();
                  }}
                />

                <section>
                  <div className="flex items-center justify-between mb-2">
                    <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-400">
                      Private Staff Notes ({dossier.notes.length})
                    </h3>
                    <span className="text-[11px] text-gray-400">Never visible to members</span>
                  </div>
                  <form onSubmit={handleAddNote} className="flex gap-2 mb-3">
                    <input
                      type="text"
                      maxLength={450}
                      value={noteText}
                      onChange={(e) => setNoteText(e.target.value)}
                      aria-label="Add a private staff note"
                      placeholder="Add a private note for other moderators..."
                      className="flex-1 rounded-lg bg-gray-900 border border-gray-700 px-3 py-2 text-sm text-white placeholder-gray-500"
                    />
                    <button
                      type="submit"
                      disabled={savingNote || !noteText.trim()}
                      className="inline-flex items-center gap-1 px-3 py-2 rounded-lg text-xs font-semibold bg-indigo-600 hover:bg-indigo-500 text-white disabled:opacity-50"
                    >
                      <PlusIcon className="h-4 w-4" />
                      Add
                    </button>
                  </form>
                  {dossier.legacy_notes && (
                    <div className="mb-2 rounded-lg bg-gray-900/60 border border-gray-700 px-3 py-2 text-xs text-gray-300">
                      <span className="text-gray-500 uppercase font-semibold mr-2">Legacy Note:</span>
                      {dossier.legacy_notes}
                    </div>
                  )}
                  {dossier.notes.length === 0 ? (
                    <p className="text-xs text-gray-500">No private staff notes yet.</p>
                  ) : (
                    <div className="space-y-2">
                      {dossier.notes.map((n) => (
                        <div
                          key={n.id}
                          className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-3 flex items-start justify-between gap-2"
                        >
                          <div className="min-w-0">
                            <p className="text-sm text-gray-200 break-words">{n.content}</p>
                            <p className="text-[11px] text-gray-500 mt-1">
                              #{n.id} · By {n.author_name} · <TimeDisplay value={n.created_at} />
                            </p>
                          </div>
                          <button
                            type="button"
                            onClick={() => setDeleteNoteTarget(n)}
                            className="text-gray-500 hover:text-red-400 p-1 rounded shrink-0"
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
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-400 mb-2">
                    Warnings ({dossier.warnings.length})
                  </h3>
                  {dossier.warnings.length === 0 ? (
                    <p className="text-xs text-gray-500">Clean record, with no warnings on file.</p>
                  ) : (
                    <div className="space-y-2">
                      {dossier.warnings.map((w) => (
                        <div
                          key={w.id}
                          className="rounded-lg bg-gray-900/80 border border-gray-700/80 p-3 space-y-1.5"
                        >
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex items-center gap-2">
                              <span
                                className={`px-2 py-0.5 rounded-full text-[11px] font-semibold ${
                                  w.warning_type === 'red'
                                    ? 'bg-red-900/70 text-red-200 border border-red-700'
                                    : 'bg-amber-900/70 text-amber-200 border border-amber-700'
                                }`}
                              >
                                {w.warning_type === 'red' ? 'Red' : 'Yellow'} #{w.id}
                              </span>
                              <span className="text-xs text-gray-400">
                                {w.is_active ? 'Open' : 'Resolved'} · <TimeDisplay value={w.created_at} />
                              </span>
                            </div>
                            {w.is_active && (
                              <button
                                type="button"
                                onClick={() => handleQuickResolveWarn(w.id)}
                                className="text-xs text-emerald-300 hover:text-emerald-200 font-medium"
                              >
                                Resolve
                              </button>
                            )}
                          </div>
                          <p className="text-sm text-gray-200">{w.reason}</p>
                          <p className="text-[11px] text-gray-500">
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
                  <h3 className="text-xs font-semibold uppercase tracking-wider text-gray-400 mb-2">
                    Recent Activity History
                  </h3>
                  {dossier.recent_mod_logs.length === 0 ? (
                    <p className="text-xs text-gray-500">No logged moderation events yet.</p>
                  ) : (
                    <div className="space-y-2">
                      {dossier.recent_mod_logs.slice(0, 12).map((log) => (
                        <div
                          key={log.id}
                          className="rounded-lg bg-gray-900/60 border border-gray-700/60 px-3 py-2 text-xs"
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className={`px-2 py-0.5 rounded-full font-medium ${actionBadgeClasses(log.action)}`}>
                              {humanizeAction(log.action)}
                            </span>
                            <TimeDisplay value={log.created_at} className="text-gray-500" />
                          </div>
                          {log.reason && <p className="text-gray-300 mt-1 break-words">{log.reason}</p>}
                          <p className="text-gray-500 mt-0.5">By {log.moderator_name}</p>
                        </div>
                      ))}
                    </div>
                  )}
                </section>
              </>
            ) : null}
          </div>
        </div>
      </div>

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
