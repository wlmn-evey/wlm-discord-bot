import React, { useCallback, useEffect, useState } from 'react';
import {
  ArchiveBoxIcon,
  ArrowDownTrayIcon,
  ArrowPathIcon,
  CheckBadgeIcon,
  Cog6ToothIcon,
  ShieldCheckIcon,
  TrashIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch } from '../api';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import ConfirmDialog from '../components/ConfirmDialog';
import TimeDisplay from '../components/TimeDisplay';

const STATUS_BADGES = {
  pending: 'bg-amber-500/15 text-amber-300 border-amber-500/40',
  in_progress: 'bg-sky-500/15 text-sky-300 border-sky-500/40',
  completed: 'bg-emerald-500/15 text-emerald-300 border-emerald-500/40',
  rejected: 'bg-rose-500/15 text-rose-300 border-rose-500/40',
};

function formatSteps(steps, actions) {
  const matches = (steps || []).filter((s) => actions.includes(s.action) && s.row_count > 0);
  if (matches.length === 0) return 'None';
  return matches.map((s) => `${s.label} (${s.row_count})`).join(', ');
}

export default function PrivacyAdmin() {
  const toast = useToast();
  const [tab, setTab] = useState('dsrs');
  const [statusFilter, setStatusFilter] = useState('');
  const [dsrs, setDsrs] = useState([]);
  const [dsrTotal, setDsrTotal] = useState(0);
  const [archive, setArchive] = useState([]);
  const [archiveTotal, setArchiveTotal] = useState(0);
  const [settings, setSettings] = useState(null);
  const [settingsForm, setSettingsForm] = useState({
    public_dsr_url: '',
    retention_days: 365,
    dsr_archive_days: 90,
  });
  const [retentionReport, setRetentionReport] = useState(null);
  const [loading, setLoading] = useState(false);

  const [selectedDsr, setSelectedDsr] = useState(null);
  const [noteDraft, setNoteDraft] = useState('');
  const [statusDraft, setStatusDraft] = useState('pending');
  const [erasurePreview, setErasurePreview] = useState(null);
  const [confirmExecute, setConfirmExecute] = useState(false);
  const [busy, setBusy] = useState(false);

  const loadDsrs = useCallback(async () => {
    const params = new URLSearchParams({ limit: '50', offset: '0' });
    if (statusFilter) params.set('status', statusFilter);
    const res = await apiFetch(`/api/admin/privacy/dsrs?${params.toString()}`);
    setDsrs(res.requests || []);
    setDsrTotal(res.total || 0);
  }, [statusFilter]);

  const loadArchive = useCallback(async () => {
    const res = await apiFetch('/api/admin/privacy/dsr-archive?limit=50&offset=0');
    setArchive(res.entries || []);
    setArchiveTotal(res.total || 0);
  }, []);

  const loadSettings = useCallback(async () => {
    const cfg = await apiFetch('/api/admin/privacy/settings');
    setSettings(cfg);
    setSettingsForm({
      public_dsr_url: cfg.public_dsr_url || '',
      retention_days: cfg.retention_days ?? 365,
      dsr_archive_days: cfg.dsr_archive_days ?? 90,
    });
  }, []);

  const refreshCurrent = useCallback(async () => {
    setLoading(true);
    try {
      if (tab === 'dsrs') await loadDsrs();
      if (tab === 'archive') await loadArchive();
      if (tab === 'settings') await loadSettings();
    } catch (err) {
      toast.error(err.message || 'Failed to load privacy data.');
    } finally {
      setLoading(false);
    }
  }, [tab, loadDsrs, loadArchive, loadSettings, toast]);

  useEffect(() => {
    refreshCurrent();
  }, [refreshCurrent]);

  const openDsrDetail = async (id) => {
    setBusy(true);
    setErasurePreview(null);
    try {
      const detail = await apiFetch(`/api/admin/privacy/dsrs/${id}`);
      setSelectedDsr(detail);
      setStatusDraft(detail.status);
      setNoteDraft(detail.admin_notes || '');
    } catch (err) {
      toast.error(err.message || 'Could not load DSR details.');
    } finally {
      setBusy(false);
    }
  };

  const handleVerifyIdentity = async () => {
    if (!selectedDsr) return;
    setBusy(true);
    try {
      const updated = await apiFetch(`/api/admin/privacy/dsrs/${selectedDsr.id}/verify-identity`, {
        method: 'POST',
      });
      setSelectedDsr(updated);
      setStatusDraft(updated.status);
      toast.success(`Identity verified for request #${updated.id}.`);
      await loadDsrs();
    } catch (err) {
      toast.error(err.message || 'Failed to verify identity.');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveDsr = async () => {
    if (!selectedDsr) return;
    setBusy(true);
    try {
      const updated = await apiFetch(`/api/admin/privacy/dsrs/${selectedDsr.id}`, {
        method: 'PATCH',
        body: JSON.stringify({
          status: statusDraft,
          admin_notes: noteDraft,
        }),
      });
      setSelectedDsr(updated);
      toast.success(`Updated request #${updated.id}.`);
      await loadDsrs();
    } catch (err) {
      toast.error(err.message || 'Could not update request.');
    } finally {
      setBusy(false);
    }
  };

  const handleAdminExport = async (format) => {
    if (!selectedDsr) return;
    setBusy(true);
    try {
      const filename = await apiDownload(
        `/api/admin/privacy/dsrs/${selectedDsr.id}/export?format=${format}`,
        { filenameFallback: `wlm-dsr-${selectedDsr.id}-export.${format}` }
      );
      toast.success(`Downloaded ${filename}.`);
    } catch (err) {
      toast.error(err.message || 'Export failed.');
    } finally {
      setBusy(false);
    }
  };

  const handlePreviewErasure = async () => {
    if (!selectedDsr) return;
    setBusy(true);
    try {
      const res = await apiFetch(`/api/admin/privacy/dsrs/${selectedDsr.id}/execute`, {
        method: 'POST',
      });
      setErasurePreview(res.summary);
    } catch (err) {
      toast.error(err.message || 'Could not preview erasure.');
    } finally {
      setBusy(false);
    }
  };

  const handleExecuteErasure = async () => {
    if (!selectedDsr) return;
    setConfirmExecute(false);
    setBusy(true);
    try {
      const res = await apiFetch(`/api/admin/privacy/dsrs/${selectedDsr.id}/execute?confirm=true`, {
        method: 'POST',
      });
      toast.success(
        `Erasure completed for DSR #${selectedDsr.id} (${res.summary.total_deleted} deleted, ${res.summary.total_anonymized} anonymized).`
      );
      setErasurePreview(null);
      await openDsrDetail(selectedDsr.id);
      await loadDsrs();
    } catch (err) {
      toast.error(err.message || 'Erasure failed.');
    } finally {
      setBusy(false);
    }
  };

  const handleSaveSettings = async (e) => {
    e.preventDefault();
    setBusy(true);
    try {
      const updated = await apiFetch('/api/admin/privacy/settings', {
        method: 'PUT',
        body: JSON.stringify({
          public_dsr_url: settingsForm.public_dsr_url.trim() || null,
          retention_days: Number(settingsForm.retention_days),
          dsr_archive_days: Number(settingsForm.dsr_archive_days),
        }),
      });
      setSettings(updated);
      toast.success('Privacy & retention settings saved.');
    } catch (err) {
      toast.error(err.message || 'Could not save settings.');
    } finally {
      setBusy(false);
    }
  };

  const handleRunRetention = async () => {
    setBusy(true);
    try {
      const report = await apiFetch('/api/admin/privacy/retention/run', { method: 'POST' });
      setRetentionReport(report);
      toast.success('Retention cleanup sweep finished.');
    } catch (err) {
      toast.error(err.message || 'Retention sweep failed.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <PageGuideLayout
      pageKey="privacy-admin"
      title="Privacy & Data Requests"
      subtitle="Verify and fulfill member data requests, inspect the privacy compliance archive, and manage retention schedules."
    >
      <div className="space-y-6">
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-800 pb-3">
          <div className="flex flex-wrap gap-2">
            {[
              { id: 'dsrs', label: `Data Requests (${dsrTotal})`, icon: ShieldCheckIcon },
              { id: 'archive', label: `Compliance Archive (${archiveTotal})`, icon: ArchiveBoxIcon },
              { id: 'settings', label: 'Settings & Retention', icon: Cog6ToothIcon },
            ].map((item) => (
              <button
                key={item.id}
                type="button"
                onClick={() => setTab(item.id)}
                className={`inline-flex items-center gap-2 rounded-lg px-3.5 py-2 text-sm font-medium transition ${
                  tab === item.id
                    ? 'bg-indigo-600/20 text-indigo-200 border border-indigo-500/40'
                    : 'bg-gray-800/70 text-gray-300 border border-gray-700 hover:text-white'
                }`}
              >
                <item.icon className="h-4 w-4" />
                {item.label}
              </button>
            ))}
          </div>
          <button
            type="button"
            onClick={refreshCurrent}
            disabled={loading}
            className="inline-flex items-center gap-1.5 rounded-lg bg-gray-800 hover:bg-gray-700 border border-gray-700 px-3 py-2 text-xs font-semibold text-gray-200 transition"
          >
            <ArrowPathIcon className={`h-4 w-4 ${loading ? 'animate-spin' : ''}`} />
            Refresh
          </button>
        </div>

        {tab === 'dsrs' && (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center gap-2">
              {['', 'pending', 'in_progress', 'completed', 'rejected'].map((st) => (
                <button
                  key={st || 'all'}
                  type="button"
                  onClick={() => setStatusFilter(st)}
                  className={`rounded-full px-3 py-1 text-xs font-semibold border transition ${
                    statusFilter === st
                      ? 'bg-indigo-600/25 border-indigo-500 text-indigo-200'
                      : 'bg-gray-800 border-gray-700 text-gray-300 hover:text-white'
                  }`}
                >
                  {st ? st.replace('_', ' ') : 'All Statuses'}
                </button>
              ))}
            </div>

            <div className="bg-gray-800 border border-gray-700 rounded-xl overflow-hidden">
              <div className="overflow-x-auto">
                <table className="min-w-full divide-y divide-gray-700 text-sm">
                  <thead className="bg-gray-900/60 text-xs uppercase text-gray-400">
                    <tr>
                      <th className="px-4 py-3 text-left">ID</th>
                      <th className="px-4 py-3 text-left">Requester (Masked)</th>
                      <th className="px-4 py-3 text-left">Request</th>
                      <th className="px-4 py-3 text-left">Identity</th>
                      <th className="px-4 py-3 text-left">Status</th>
                      <th className="px-4 py-3 text-left">Submitted</th>
                      <th className="px-4 py-3 text-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-gray-700/70">
                    {dsrs.length === 0 ? (
                      <tr>
                        <td colSpan={7} className="px-4 py-10 text-center text-gray-400">
                          No data requests found for this filter.
                        </td>
                      </tr>
                    ) : (
                      dsrs.map((r) => (
                        <tr key={r.id} className="hover:bg-gray-700/30">
                          <td className="px-4 py-3 font-mono text-xs text-gray-300">#{r.id}</td>
                          <td className="px-4 py-3">
                            <div className="font-mono text-xs text-gray-200">{r.masked_user_id}</div>
                            {r.discord_username && (
                              <div className="text-xs text-gray-400">@{r.discord_username}</div>
                            )}
                          </td>
                          <td className="px-4 py-3 text-gray-200">{r.request_type_label}</td>
                          <td className="px-4 py-3">
                            {r.identity_verified ? (
                              <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/15 border border-emerald-500/40 px-2.5 py-0.5 text-xs font-medium text-emerald-300">
                                <CheckBadgeIcon className="h-3.5 w-3.5" />
                                Verified
                              </span>
                            ) : (
                              <span className="inline-flex rounded-full bg-gray-700 px-2.5 py-0.5 text-xs text-gray-300">
                                Unverified
                              </span>
                            )}
                          </td>
                          <td className="px-4 py-3">
                            <span
                              className={`inline-flex rounded-full border px-2.5 py-0.5 text-xs font-semibold capitalize ${
                                STATUS_BADGES[r.status] || 'bg-gray-700 text-gray-200 border-gray-600'
                              }`}
                            >
                              {r.status.replace('_', ' ')}
                            </span>
                          </td>
                          <td className="px-4 py-3 text-xs text-gray-400">
                            <TimeDisplay value={r.created_at} />
                          </td>
                          <td className="px-4 py-3 text-right">
                            <button
                              type="button"
                              onClick={() => openDsrDetail(r.id)}
                              className="rounded-lg bg-indigo-600/20 hover:bg-indigo-600/35 border border-indigo-500/40 px-3 py-1.5 text-xs font-semibold text-indigo-200 transition"
                            >
                              Inspect
                            </button>
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        )}

        {tab === 'archive' && (
          <div className="space-y-3">
            <p className="text-xs text-gray-400">
              Finalized requests older than the archive threshold are moved here with a one-way salted SHA-256 user hash (no plaintext Discord IDs, usernames, or free-text notes).
            </p>
            <div className="bg-gray-800 border border-gray-700 rounded-xl overflow-hidden">
              <div className="overflow-x-auto">
                <table className="min-w-full divide-y divide-gray-700 text-sm">
                  <thead className="bg-gray-900/60 text-xs uppercase text-gray-400">
                    <tr>
                      <th className="px-4 py-3 text-left">Original ID</th>
                      <th className="px-4 py-3 text-left">User Hash (SHA-256)</th>
                      <th className="px-4 py-3 text-left">Type</th>
                      <th className="px-4 py-3 text-left">Outcome</th>
                      <th className="px-4 py-3 text-left">Verified</th>
                      <th className="px-4 py-3 text-left">Archived</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-gray-700/70">
                    {archive.length === 0 ? (
                      <tr>
                        <td colSpan={6} className="px-4 py-10 text-center text-gray-400">
                          No archived compliance entries yet.
                        </td>
                      </tr>
                    ) : (
                      archive.map((row) => (
                        <tr key={row.id}>
                          <td className="px-4 py-3 font-mono text-xs text-gray-300">#{row.original_dsr_id}</td>
                          <td className="px-4 py-3 font-mono text-xs text-gray-400">
                            {row.user_id_hash.slice(0, 16)}…
                          </td>
                          <td className="px-4 py-3 text-gray-200 capitalize">{row.request_type}</td>
                          <td className="px-4 py-3 text-gray-200 capitalize">{row.final_status}</td>
                          <td className="px-4 py-3 text-xs text-gray-300">
                            {row.identity_verified ? 'Yes' : 'No'}
                          </td>
                          <td className="px-4 py-3 text-xs text-gray-400">
                            <TimeDisplay value={row.archived_at} />
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        )}

        {tab === 'settings' && (
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-6">
            <form
              onSubmit={handleSaveSettings}
              className="bg-gray-800 border border-gray-700 rounded-xl p-6 space-y-4"
            >
              <h2 className="text-lg font-semibold text-white">Privacy &amp; Retention Settings</h2>
              <div>
                <label className="block text-sm font-medium text-gray-200 mb-1">
                  Public Data Request URL (shown in moderation DMs)
                </label>
                <input
                  type="url"
                  value={settingsForm.public_dsr_url}
                  onChange={(e) =>
                    setSettingsForm((prev) => ({ ...prev, public_dsr_url: e.target.value }))
                  }
                  placeholder="https://bot.example.com/privacy/request"
                  className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white placeholder-gray-500"
                />
                <p className="text-xs text-gray-400 mt-1">
                  Included as a plain-English &ldquo;Your data rights&rdquo; footer on timeout, kick, and ban DMs.
                </p>
              </div>
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                <div>
                  <label className="block text-sm font-medium text-gray-200 mb-1">
                    General Retention Window (days)
                  </label>
                  <input
                    type="number"
                    min={30}
                    max={3650}
                    value={settingsForm.retention_days}
                    onChange={(e) =>
                      setSettingsForm((prev) => ({ ...prev, retention_days: e.target.value }))
                    }
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
                  />
                </div>
                <div>
                  <label className="block text-sm font-medium text-gray-200 mb-1">
                    Archive Finalized DSRs After (days)
                  </label>
                  <input
                    type="number"
                    min={7}
                    max={3650}
                    value={settingsForm.dsr_archive_days}
                    onChange={(e) =>
                      setSettingsForm((prev) => ({ ...prev, dsr_archive_days: e.target.value }))
                    }
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
                  />
                </div>
              </div>
              <button
                type="submit"
                disabled={busy}
                className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-60 px-4 py-2 text-sm font-semibold text-white transition"
              >
                {busy ? 'Saving...' : 'Save Privacy Settings'}
              </button>
              {settings?.updated_at && (
                <p className="text-xs text-gray-400">
                  Last saved <TimeDisplay value={settings.updated_at} />
                </p>
              )}
            </form>

            <div className="bg-gray-800 border border-gray-700 rounded-xl p-6 space-y-4">
              <h2 className="text-lg font-semibold text-white">Daily Retention Sweep</h2>
              <p className="text-sm text-gray-300 leading-relaxed">
                Runs automatically once every 24 hours to archive old finalized DSRs (with fail-closed archive verification before deleting live rows), anonymize old lifted opt-outs and revoked consents, and prune expired sessions and old channel-health snapshots.
              </p>
              <button
                type="button"
                disabled={busy}
                onClick={handleRunRetention}
                className="rounded-lg bg-amber-600/80 hover:bg-amber-600 disabled:opacity-60 px-4 py-2 text-sm font-semibold text-white transition"
              >
                {busy ? 'Running Sweep...' : 'Run Retention Sweep Now'}
              </button>
              {retentionReport && (
                <div className="rounded-lg bg-gray-900 border border-gray-700 p-4 text-xs text-gray-200 space-y-1">
                  <p>DSRs archived: <strong>{retentionReport.dsrs_archived}</strong></p>
                  <p>DSRs skipped (archive integrity mismatch): <strong>{retentionReport.dsrs_skipped_integrity}</strong></p>
                  <p>Old lifted restrictions anonymized: <strong>{retentionReport.lifted_restrictions_anonymized}</strong></p>
                  <p>Old revoked consents anonymized: <strong>{retentionReport.revoked_consents_scrubbed}</strong></p>
                  <p>Stale sessions pruned: <strong>{retentionReport.stale_sessions_pruned}</strong></p>
                  <p>Old SAM history rows pruned: <strong>{retentionReport.sam_history_pruned}</strong></p>
                </div>
              )}
            </div>
          </div>
        )}
      </div>

      {/* DSR Detail Modal */}
      {selectedDsr && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4 bg-black/70"
          role="dialog"
          aria-modal="true"
        >
          <div className="bg-gray-800 border border-gray-700 rounded-2xl max-w-2xl w-full max-h-[90vh] overflow-y-auto p-6 space-y-5 shadow-2xl">
            <div className="flex items-start justify-between gap-4">
              <div>
                <h2 className="text-lg font-bold text-white">
                  Data Request #{selectedDsr.id} · {selectedDsr.request_type_label}
                </h2>
                <p className="text-xs text-gray-400 font-mono mt-0.5">
                  User ID: {selectedDsr.discord_user_id}
                  {selectedDsr.discord_username ? ` (@${selectedDsr.discord_username})` : ''}
                </p>
              </div>
              <button
                type="button"
                onClick={() => {
                  setSelectedDsr(null);
                  setErasurePreview(null);
                }}
                className="text-gray-400 hover:text-white p-1"
                aria-label="Close modal"
              >
                <XMarkIcon className="h-5 w-5" />
              </button>
            </div>

            {selectedDsr.requester_notes && (
              <div className="rounded-lg bg-gray-900 border border-gray-700 p-3.5 text-sm text-gray-200">
                <p className="text-xs uppercase text-gray-400 mb-1">Requester Notes</p>
                <p className="whitespace-pre-wrap">{selectedDsr.requester_notes}</p>
              </div>
            )}

            {/* Step 1: Identity Verification */}
            <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 flex flex-wrap items-center justify-between gap-3">
              <div>
                <p className="text-sm font-semibold text-white">1. Identity Verification</p>
                <p className="text-xs text-gray-400">
                  {selectedDsr.identity_verified
                    ? 'Verified — exports and erasure actions are unlocked.'
                    : 'Confirm the requester owns this Discord account before exporting or deleting data.'}
                </p>
              </div>
              {selectedDsr.identity_verified ? (
                <span className="inline-flex items-center gap-1.5 rounded-full bg-emerald-500/15 border border-emerald-500/40 px-3 py-1 text-xs font-semibold text-emerald-300">
                  <CheckBadgeIcon className="h-4 w-4" />
                  Verified
                </span>
              ) : (
                <button
                  type="button"
                  disabled={busy}
                  onClick={handleVerifyIdentity}
                  className="rounded-lg bg-emerald-600 hover:bg-emerald-500 disabled:opacity-60 px-3.5 py-2 text-xs font-semibold text-white transition"
                >
                  Mark Identity Verified
                </button>
              )}
            </div>

            {/* Step 2: Export */}
            <div className="rounded-xl bg-gray-900/70 border border-gray-700 p-4 space-y-3">
              <div>
                <p className="text-sm font-semibold text-white">2. Subject Data Export</p>
                <p className="text-xs text-gray-400">
                  Downloads a member-safe export (internal staff notes omitted) and writes an accountability log entry.
                </p>
              </div>
              <div className="flex flex-wrap gap-2">
                <button
                  type="button"
                  disabled={busy || !selectedDsr.identity_verified}
                  onClick={() => handleAdminExport('json')}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-white"
                >
                  <ArrowDownTrayIcon className="h-4 w-4" />
                  Export JSON
                </button>
                <button
                  type="button"
                  disabled={busy || !selectedDsr.identity_verified}
                  onClick={() => handleAdminExport('csv')}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-gray-700 hover:bg-gray-600 disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-gray-100"
                >
                  <ArrowDownTrayIcon className="h-4 w-4" />
                  Export CSV
                </button>
              </div>
            </div>

            {/* Step 3: Erasure Workflow (only for erasure DSRs) */}
            {selectedDsr.request_type === 'erasure' &&
              selectedDsr.status !== 'completed' &&
              selectedDsr.status !== 'rejected' && (
                <div className="rounded-xl bg-red-950/30 border border-red-700/60 p-4 space-y-3">
                  <div className="flex items-center justify-between gap-3">
                    <div>
                      <p className="text-sm font-semibold text-red-200">3. Execute Erasure</p>
                      <p className="text-xs text-red-100/80">
                        Erasure requests can only be completed by running this atomic erasure workflow.
                      </p>
                    </div>
                    <button
                      type="button"
                      disabled={busy || !selectedDsr.identity_verified}
                      onClick={handlePreviewErasure}
                      className="rounded-lg bg-red-600/80 hover:bg-red-600 disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-white"
                    >
                      Preview Impact
                    </button>
                  </div>
                  {erasurePreview && (
                    <div className="rounded-lg bg-gray-900 border border-red-600/40 p-3 text-xs text-gray-200 space-y-1.5">
                      <p>
                        <strong>Delete ({erasurePreview.total_deleted}):</strong>{' '}
                        {formatSteps(erasurePreview.steps, ['hard_delete'])}
                      </p>
                      <p>
                        <strong>Anonymize ({erasurePreview.total_anonymized}):</strong>{' '}
                        {formatSteps(erasurePreview.steps, ['anonymize', 'sentinel'])}
                      </p>
                      <p>
                        <strong>Exempt Safety Records ({erasurePreview.total_exempt}):</strong>{' '}
                        {formatSteps(erasurePreview.steps, ['exempt'])}
                      </p>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => setConfirmExecute(true)}
                        className="mt-2 inline-flex items-center gap-1.5 rounded-lg bg-red-600 hover:bg-red-500 px-3.5 py-2 text-xs font-semibold text-white"
                      >
                        <TrashIcon className="h-4 w-4" />
                        Execute Permanent Erasure
                      </button>
                    </div>
                  )}
                </div>
              )}

            {/* Status & Admin Notes */}
            <div className="space-y-3 border-t border-gray-700 pt-4">
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label className="block text-xs font-medium text-gray-300 mb-1">Status</label>
                  <select
                    value={statusDraft}
                    onChange={(e) => setStatusDraft(e.target.value)}
                    disabled={selectedDsr.status === 'completed' || selectedDsr.status === 'rejected'}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white disabled:opacity-60"
                  >
                    <option value="pending">Pending</option>
                    <option value="in_progress">In Progress</option>
                    {selectedDsr.request_type !== 'erasure' && (
                      <option value="completed">Completed</option>
                    )}
                    <option value="rejected">Rejected</option>
                  </select>
                </div>
              </div>
              <div>
                <label className="block text-xs font-medium text-gray-300 mb-1">
                  Internal Admin Notes (never exported to members)
                </label>
                <textarea
                  rows={3}
                  value={noteDraft}
                  onChange={(e) => setNoteDraft(e.target.value)}
                  className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
                />
              </div>
              <div className="flex justify-end gap-2">
                <button
                  type="button"
                  onClick={() => setSelectedDsr(null)}
                  className="rounded-lg bg-gray-700 hover:bg-gray-600 px-4 py-2 text-xs font-semibold text-gray-100"
                >
                  Close
                </button>
                <button
                  type="button"
                  disabled={busy}
                  onClick={handleSaveDsr}
                  className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-60 px-4 py-2 text-xs font-semibold text-white"
                >
                  Save Changes
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      <ConfirmDialog
        open={confirmExecute}
        variant="danger"
        title="Execute Permanent Personal Data Erasure?"
        description="This permanently deletes the member's progression, games, votes, and sessions, redacts/anonymizes their community posts, and marks this DSR completed. This cannot be undone."
        confirmLabel="Execute Erasure"
        cancelLabel="Cancel"
        onConfirm={handleExecuteErasure}
        onCancel={() => setConfirmExecute(false)}
      />
    </PageGuideLayout>
  );
}
