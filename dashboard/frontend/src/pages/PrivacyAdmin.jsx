import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  ArchiveBoxIcon,
  ArrowDownTrayIcon,
  ArrowPathIcon,
  CheckBadgeIcon,
  Cog6ToothIcon,
  ExclamationTriangleIcon,
  ShieldCheckIcon,
  TrashIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiDownload, apiFetch, isAbortError } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useFocusTrap } from '../hooks/useFocusTrap';
import { useToast } from '../context/ToastContext';
import PageGuideLayout from '../components/PageGuideLayout';
import TelescopingRibbon from '../components/synthesis/TelescopingRibbon';
import ConfirmDialog from '../components/ConfirmDialog';
import StepUpConfirmModal, { STEP_UP_HEADER_NAME } from '../components/StepUpConfirmModal';
import ModalPortal from '../components/ModalPortal';
import TimeDisplay from '../components/TimeDisplay';
import { useModalEscape } from '../components/modalStack';
import { handleRovingKeyDown } from '../utils/a11y';
import { formatNumber } from '../utils/format';

const PAGE_SIZE = 50;

const STATUS_BADGES = {
  pending: 'bg-ochre-bg text-ochre-ink border-ochre-border',
  in_progress: 'bg-sky-bg text-sky-ink border-sky-border',
  completed: 'bg-sage-bg text-sage-ink border-sage-border',
  rejected: 'bg-clay-bg text-clay-ink border-clay-border',
};

/** Requests that were answered have no deadline anymore. */
function isOverdue({ due_at: dueAt }) {
  return Boolean(dueAt) && new Date(dueAt).getTime() < Date.now();
}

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
  const [allDsrTotal, setAllDsrTotal] = useState(0);
  const [pendingTotal, setPendingTotal] = useState(0);
  const [inProgressTotal, setInProgressTotal] = useState(0);
  const [dsrOffset, setDsrOffset] = useState(0);
  const [archive, setArchive] = useState([]);
  const [archiveTotal, setArchiveTotal] = useState(0);
  const [archiveOffset, setArchiveOffset] = useState(0);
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
  const [confirmRetention, setConfirmRetention] = useState(false);
  const [busy, setBusy] = useState(false);

  const modalRef = useRef(null);

  const closeDsrModal = useCallback(() => {
    if (busy) return;
    setSelectedDsr(null);
    setErasurePreview(null);
  }, [busy]);

  useFocusTrap(modalRef, Boolean(selectedDsr));
  useModalEscape(Boolean(selectedDsr), closeDsrModal, busy);

  const tabGuard = useAbortableRequest();
  const dsrDetailGuard = useAbortableRequest();
  const summaryGuard = useAbortableRequest();
  const fieldId = useId();
  const tabRefs = useRef([]);

  const privacyTabs = useMemo(
    () => [
      {
        id: 'dsrs',
        label: 'Data Requests',
        count: allDsrTotal,
        urgent: pendingTotal > 0,
        icon: ShieldCheckIcon,
      },
      {
        id: 'archive',
        label: 'Compliance Archive',
        count: archiveTotal,
        urgent: false,
        icon: ArchiveBoxIcon,
      },
      {
        id: 'settings',
        label: 'Settings & Retention',
        count: null,
        urgent: false,
        icon: Cog6ToothIcon,
      },
    ],
    [allDsrTotal, pendingTotal, archiveTotal]
  );

  const refreshSummaryCounts = useCallback(async () => {
    const { signal, isCurrent } = summaryGuard.begin();
    const [allRes, pendingRes, inProgRes, archRes] = await Promise.allSettled([
      apiFetch('/api/admin/privacy/dsrs?limit=1&offset=0', { signal }),
      apiFetch('/api/admin/privacy/dsrs?status=pending&limit=1&offset=0', { signal }),
      apiFetch('/api/admin/privacy/dsrs?status=in_progress&limit=1&offset=0', { signal }),
      apiFetch('/api/admin/privacy/dsr-archive?limit=1&offset=0', { signal }),
    ]);
    if (!isCurrent()) return;
    if (allRes.status === 'fulfilled') setAllDsrTotal(allRes.value.total || 0);
    if (pendingRes.status === 'fulfilled') setPendingTotal(pendingRes.value.total || 0);
    if (inProgRes.status === 'fulfilled') setInProgressTotal(inProgRes.value.total || 0);
    if (archRes.status === 'fulfilled') setArchiveTotal(archRes.value.total || 0);
  }, [summaryGuard]);

  const loadDsrs = useCallback(
    async (signal) => {
      const params = new URLSearchParams({
        limit: String(PAGE_SIZE),
        offset: String(dsrOffset),
      });
      if (statusFilter) params.set('status', statusFilter);
      const res = await apiFetch(`/api/admin/privacy/dsrs?${params.toString()}`, { signal });
      if (signal?.aborted) return;
      const total = res.total || 0;
      if (dsrOffset > 0 && dsrOffset >= total) {
        const clamped = total > 0 ? Math.floor((total - 1) / PAGE_SIZE) * PAGE_SIZE : 0;
        setDsrOffset(clamped);
        return;
      }
      setDsrs(res.requests || []);
      setDsrTotal(total);
      if (!statusFilter) setAllDsrTotal(total);
      if (statusFilter === 'pending') setPendingTotal(total);
      if (statusFilter === 'in_progress') setInProgressTotal(total);
    },
    [statusFilter, dsrOffset]
  );

  const loadArchive = useCallback(
    async (signal) => {
      const res = await apiFetch(
        `/api/admin/privacy/dsr-archive?limit=${PAGE_SIZE}&offset=${archiveOffset}`,
        { signal }
      );
      if (signal?.aborted) return;
      const total = res.total || 0;
      if (archiveOffset > 0 && archiveOffset >= total) {
        const clamped = total > 0 ? Math.floor((total - 1) / PAGE_SIZE) * PAGE_SIZE : 0;
        setArchiveOffset(clamped);
        return;
      }
      setArchive(res.entries || []);
      setArchiveTotal(total);
    },
    [archiveOffset]
  );

  const loadSettings = useCallback(async (signal) => {
    const cfg = await apiFetch('/api/admin/privacy/settings', { signal });
    if (signal?.aborted) return;
    setSettings(cfg);
    setSettingsForm({
      public_dsr_url: cfg.public_dsr_url || '',
      retention_days: cfg.retention_days ?? 365,
      dsr_archive_days: cfg.dsr_archive_days ?? 90,
    });
  }, []);

  const refreshCurrent = useCallback(async () => {
    const { signal, isCurrent } = tabGuard.begin();
    setLoading(true);
    try {
      if (tab === 'dsrs') await loadDsrs(signal);
      if (tab === 'archive') await loadArchive(signal);
      if (tab === 'settings') await loadSettings(signal);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message || 'Failed to load privacy data.');
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }, [tab, loadDsrs, loadArchive, loadSettings, toast, tabGuard]);

  const handleManualRefresh = useCallback(async () => {
    await Promise.all([refreshCurrent(), refreshSummaryCounts()]);
  }, [refreshCurrent, refreshSummaryCounts]);

  useEffect(() => {
    refreshCurrent();
  }, [refreshCurrent]);

  // Preload Compliance Archive, pending/in-progress counts, and retention settings on initial mount
  // so ribbon telemetry and tab badges are accurate before switching tabs.
  useEffect(() => {
    const controller = new AbortController();
    Promise.allSettled([
      apiFetch('/api/admin/privacy/dsr-archive?limit=1&offset=0', { signal: controller.signal }),
      apiFetch('/api/admin/privacy/dsrs?status=pending&limit=1&offset=0', {
        signal: controller.signal,
      }),
      apiFetch('/api/admin/privacy/dsrs?status=in_progress&limit=1&offset=0', {
        signal: controller.signal,
      }),
      apiFetch('/api/admin/privacy/settings', { signal: controller.signal }),
    ]).then(([archRes, pendingRes, inProgRes, cfgRes]) => {
      if (controller.signal.aborted) return;
      if (archRes.status === 'fulfilled') setArchiveTotal(archRes.value.total || 0);
      if (pendingRes.status === 'fulfilled') setPendingTotal(pendingRes.value.total || 0);
      if (inProgRes.status === 'fulfilled') setInProgressTotal(inProgRes.value.total || 0);
      if (cfgRes.status === 'fulfilled') {
        const cfg = cfgRes.value;
        setSettings(cfg);
        setSettingsForm({
          public_dsr_url: cfg.public_dsr_url || '',
          retention_days: cfg.retention_days ?? 365,
          dsr_archive_days: cfg.dsr_archive_days ?? 90,
        });
      }
    });
    return () => controller.abort();
  }, []);

  const openDsrDetail = async (id) => {
    const { signal, isCurrent } = dsrDetailGuard.begin();
    setBusy(true);
    setErasurePreview(null);
    try {
      const detail = await apiFetch(`/api/admin/privacy/dsrs/${id}`, { signal });
      if (!isCurrent()) return;
      setSelectedDsr(detail);
      setStatusDraft(detail.status);
      setNoteDraft(detail.admin_notes || '');
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      toast.error(err.message || 'Could not load data request details.');
    } finally {
      if (isCurrent()) setBusy(false);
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
      await Promise.all([loadDsrs(), refreshSummaryCounts()]);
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
      await Promise.all([loadDsrs(), refreshSummaryCounts()]);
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

  const handleExecuteErasure = async (stepUpToken) => {
    if (!selectedDsr) return;
    setBusy(true);
    try {
      const res = await apiFetch(`/api/admin/privacy/dsrs/${selectedDsr.id}/execute?confirm=true`, {
        method: 'POST',
        headers: stepUpToken ? { [STEP_UP_HEADER_NAME]: stepUpToken } : {},
      });
      setConfirmExecute(false);
      toast.success(
        `Erasure completed for DSR #${selectedDsr.id} (${res.summary.total_deleted} deleted, ${res.summary.total_anonymized} anonymized).`
      );
      if (res.discord_cleanup_pending) {
        toast.warning('Database erasure finished. Discord cleanup is queued.');
      }
      setErasurePreview(null);
      setSelectedDsr(null);
      const refreshes = await Promise.allSettled([
        openDsrDetail(selectedDsr.id),
        loadDsrs(),
        refreshSummaryCounts(),
        ...(res.discord_cleanup_pending ? [loadSettings()] : []),
      ]);
      if (refreshes.some((result) => result.status === 'rejected')) {
        toast.warning('Erasure finished. Refresh the page to see the latest status.');
      }
    } catch (err) {
      toast.error(err.message || 'Erasure failed.');
      throw err;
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
      setConfirmRetention(false);
      setRetentionReport(report);
      if (report.dsr_archive_skipped_missing_secret) {
        toast.warning(
          'Daily retention cleanup finished for operational tables, but DSR compliance archiving was skipped because PRIVACY_ARCHIVE_HASH_SECRET (32+ chars) is not configured.'
        );
      } else {
        toast.success('Retention cleanup sweep finished.');
      }
      await Promise.all([
        loadDsrs().catch(() => {}),
        loadArchive().catch(() => {}),
        refreshSummaryCounts().catch(() => {}),
      ]);
    } catch (err) {
      toast.error(err.message || 'Retention sweep failed.');
    } finally {
      setBusy(false);
    }
  };

  const isCompletedErasure =
    selectedDsr?.request_type === 'erasure' && selectedDsr?.status === 'completed';

  const retentionDays = settings?.retention_days ?? settingsForm.retention_days;
  const archiveDays = settings?.dsr_archive_days ?? settingsForm.dsr_archive_days;
  const archiveSecretMissing = settings?.archive_hash_secret_configured === false;

  const ribbonMetrics = useMemo(
    () => [
      {
        id: 'pending',
        label: 'Pending',
        value: formatNumber(pendingTotal),
        tone: pendingTotal > 0 ? 'warning' : 'success',
      },
      {
        id: 'in_progress',
        label: 'In Progress',
        value: formatNumber(inProgressTotal),
        tone: inProgressTotal > 0 ? 'accent' : 'neutral',
      },
      {
        id: 'dsrs',
        label: 'Requests',
        value: formatNumber(allDsrTotal),
        tone: 'neutral',
      },
      {
        id: 'archive',
        label: 'Archived',
        value: formatNumber(archiveTotal),
        tone: 'neutral',
      },
    ],
    [pendingTotal, inProgressTotal, allDsrTotal, archiveTotal]
  );

  return (
    <PageGuideLayout
      pageKey="privacy-admin"
      topSlot={({ guideButton }) => (
        <TelescopingRibbon
          title="Privacy & Data Requests"
          metrics={ribbonMetrics}
          scrollContainerId="main-content"
          actions={
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={handleManualRefresh}
                disabled={loading}
                className="wlm-pressable inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink-secondary hover:text-ink border border-line disabled:opacity-50"
              >
                <ArrowPathIcon
                  className={`h-3.5 w-3.5 ${loading ? 'animate-spin' : ''}`}
                  aria-hidden="true"
                />
                Refresh
              </button>
              {guideButton}
            </div>
          }
        />
      )}
    >
      <div className="space-y-5">
        {/* Asymmetric Synthesis Dispatch Header */}
        <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
          <section
            aria-label="Privacy compliance summary"
            className="grid grid-cols-1 lg:grid-cols-12 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card"
          >
            <div className="lg:col-span-5 p-5 sm:p-6 flex flex-col justify-between gap-2">
              <div>
                <h1 className="font-display text-2xl sm:text-[1.75rem] font-extrabold tracking-tight text-ink">
                  Privacy &amp; Data Requests
                </h1>
                <p className="text-sm text-ink-secondary mt-1 max-w-md leading-relaxed">
                  Verify and fulfill member data requests, inspect the privacy compliance archive,
                  and manage retention schedules.
                </p>
              </div>
            </div>

            <div className="lg:col-span-7 grid grid-cols-2 sm:grid-cols-4 divide-y sm:divide-y-0 divide-x divide-line bg-inset/25">
              {[
                {
                  id: 'pending',
                  label: 'Pending Review',
                  value: formatNumber(pendingTotal),
                  hint: pendingTotal > 0 ? 'Needs verification' : 'Queue clear',
                  toneClass: pendingTotal > 0 ? 'text-ochre-ink' : 'text-sage-ink',
                  active: tab === 'dsrs' && statusFilter === 'pending',
                  onClick: () => {
                    setTab('dsrs');
                    setStatusFilter('pending');
                    setDsrOffset(0);
                  },
                },
                {
                  id: 'in_progress',
                  label: 'In Progress',
                  value: formatNumber(inProgressTotal),
                  hint: inProgressTotal > 0 ? 'Active handling' : 'None active',
                  toneClass: inProgressTotal > 0 ? 'text-sky-ink' : 'text-ink-muted',
                  active: tab === 'dsrs' && statusFilter === 'in_progress',
                  onClick: () => {
                    setTab('dsrs');
                    setStatusFilter('in_progress');
                    setDsrOffset(0);
                  },
                },
                {
                  id: 'archive',
                  label: 'Compliance Archive',
                  value: formatNumber(archiveTotal),
                  hint: 'Hashed IDs (HMAC)',
                  toneClass: 'text-ink-muted',
                  active: tab === 'archive',
                  onClick: () => setTab('archive'),
                },
                {
                  id: 'settings',
                  label: 'Retention Window',
                  value: `${formatNumber(retentionDays)}d`,
                  hint: `Archive at ${formatNumber(archiveDays)}d`,
                  toneClass: 'text-accent-ink',
                  active: tab === 'settings',
                  onClick: () => setTab('settings'),
                },
              ].map((cell) => (
                <button
                  key={cell.id}
                  type="button"
                  onClick={cell.onClick}
                  className={`text-left px-4 py-4 transition-colors flex flex-col justify-between gap-1.5 ${
                    cell.active ? 'bg-accent-soft/75' : 'hover:bg-hover/70'
                  }`}
                >
                  <span className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted">
                    {cell.label}
                  </span>
                  <span className="font-mono text-2xl font-bold text-ink tabular-nums">
                    {cell.value}
                  </span>
                  <span className={`text-xs font-medium ${cell.toneClass}`}>{cell.hint}</span>
                </button>
              ))}
            </div>
          </section>
        </div>

        {settings?.discord_cleanup_pending > 0 && (
          <div role="status" className="wlm-inset px-4 py-3 text-sm text-ink">
            <p className="font-semibold">Discord cleanup pending</p>
            <p>{formatNumber(settings.discord_cleanup_pending)} updates remain for this server.
              {' '}The bot retries when connected. If this count persists, check thread, message and role permissions.</p>
            {settings.discord_cleanup_retrying > 0 && (
              <p>{formatNumber(settings.discord_cleanup_retrying)} message or thread updates are awaiting retry.</p>
            )}
          </div>
        )}

        {/* Missing Archive Hash Secret Warning Banner (Decision 4A / PRIV-02) */}
        {archiveSecretMissing && (
          <div
            role="alert"
            className="rounded-xl bg-ochre-bg border border-ochre-border text-ochre-ink px-4 py-3.5 sm:px-5 flex items-start gap-3"
          >
            <ExclamationTriangleIcon className="h-5 w-5 shrink-0 mt-0.5" aria-hidden="true" />
            <div className="text-xs sm:text-sm space-y-1 leading-relaxed">
              <p className="font-semibold">
                DSR Compliance Archiving Paused: Missing{' '}
                <code className="font-mono text-xs">PRIVACY_ARCHIVE_HASH_SECRET</code>
              </p>
              <p>
                Daily retention cleanup still runs automatically for operational tables (expired
                sessions, lifted opt-outs, revoked consents, abandoned DSR scrubbing, old audit
                logs, and SAM snapshots), but finalized Data Subject Requests cannot be moved into
                the hashed compliance archive until a 32+ character{' '}
                <code className="font-mono text-xs">PRIVACY_ARCHIVE_HASH_SECRET</code> is set in the
                bot environment.
              </p>
            </div>
          </div>
        )}

        {/* Architectural Bottom-Border Hairline Tab Strip */}
        <div
          className="flex items-center gap-1 border-b border-line overflow-x-auto wlm-no-scrollbar"
          role="tablist"
          aria-label="Privacy administration sections"
        >
          {privacyTabs.map((item, idx) => {
            const selected = tab === item.id;
            return (
              <button
                key={item.id}
                id={`${fieldId}-tab-${item.id}`}
                ref={(el) => {
                  tabRefs.current[idx] = el;
                }}
                type="button"
                role="tab"
                aria-selected={selected}
                aria-controls={`${fieldId}-panel-${item.id}`}
                tabIndex={selected ? 0 : -1}
                onKeyDown={(e) =>
                  handleRovingKeyDown(
                    e,
                    privacyTabs,
                    idx,
                    (next) => setTab(next.id),
                    tabRefs
                  )
                }
                onClick={() => setTab(item.id)}
                className={`inline-flex items-center gap-2 px-3.5 py-2.5 text-xs font-semibold uppercase tracking-[0.06em] whitespace-nowrap border-b-2 transition-colors ${
                  selected
                    ? 'border-accent text-accent-ink'
                    : 'border-transparent text-ink-muted hover:text-ink hover:border-line-strong'
                }`}
              >
                <item.icon className="h-4 w-4" aria-hidden="true" />
                <span>{item.label}</span>
                {item.count !== null && (
                  <span
                    className={`font-mono text-[11px] px-1.5 py-0.5 rounded tabular-nums ${
                      item.urgent
                        ? 'bg-ochre-bg text-ochre-ink border border-ochre-border'
                        : selected
                          ? 'bg-accent-soft text-accent-ink'
                          : 'bg-inset text-ink-muted'
                    }`}
                  >
                    {formatNumber(item.count)}
                  </span>
                )}
              </button>
            );
          })}
        </div>

        {tab === 'dsrs' && (
          <div
            id={`${fieldId}-panel-dsrs`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-dsrs`}
          >
            <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              <div className="bg-inset/40 px-4 sm:px-5 py-3 flex flex-wrap items-center justify-between gap-2.5">
                <div className="flex flex-wrap items-center gap-1.5">
                  {['', 'pending', 'in_progress', 'completed', 'rejected'].map((st) => (
                    <button
                      key={st || 'all'}
                      type="button"
                      onClick={() => {
                        setStatusFilter(st);
                        setDsrOffset(0);
                      }}
                      className={`rounded-lg px-3 py-1.5 text-xs font-semibold border capitalize transition-colors ${
                        statusFilter === st
                          ? 'bg-accent-soft border-accent-border text-accent-ink'
                          : 'bg-card border-line text-ink-secondary hover:bg-hover hover:text-ink'
                      }`}
                    >
                      {st ? st.replace(/_/g, ' ') : 'All Statuses'}
                    </button>
                  ))}
                </div>
                <span className="font-mono text-xs text-ink-muted tabular-nums">
                  {formatNumber(dsrTotal)} {dsrTotal === 1 ? 'request' : 'requests'}
                </span>
              </div>

              <div className="bg-card overflow-x-auto">
                <table className="min-w-full divide-y divide-line text-sm">
                  <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted">
                    <tr>
                      <th className="px-4 py-3 text-left">ID</th>
                      <th className="px-4 py-3 text-left">Requester (Masked)</th>
                      <th className="px-4 py-3 text-left">Request</th>
                      <th className="px-4 py-3 text-left">Identity</th>
                      <th className="px-4 py-3 text-left">Status</th>
                      <th className="px-4 py-3 text-left">Submitted</th>
                      <th className="px-4 py-3 text-left">Answer Due</th>
                      <th className="px-4 py-3 text-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-line">
                    {loading && dsrs.length === 0 ? (
                      <tr>
                        <td colSpan={8} className="px-4 py-10 text-center text-ink-muted">
                          Loading data requests...
                        </td>
                      </tr>
                    ) : dsrs.length === 0 ? (
                      <tr>
                        <td colSpan={8} className="px-4 py-10 text-center text-ink-muted">
                          No data requests found for this filter.
                        </td>
                      </tr>
                    ) : (
                      dsrs.map((r) => (
                        <tr key={r.id} className="hover:bg-hover/60 transition-colors">
                          <td className="px-4 py-3 font-mono text-xs text-ink-secondary tabular-nums">
                            #{r.id}
                          </td>
                          <td className="px-4 py-3">
                            <div className="font-mono text-xs text-ink">{r.masked_user_id}</div>
                            {r.discord_username && (
                              <div className="text-xs text-ink-muted">@{r.discord_username}</div>
                            )}
                          </td>
                          <td className="px-4 py-3 text-ink font-medium">{r.request_type_label}</td>
                          <td className="px-4 py-3">
                            {r.identity_verified ? (
                              <span className="inline-flex items-center gap-1 rounded-md bg-sage-bg border border-sage-border px-2 py-0.5 text-xs font-semibold text-sage-ink">
                                <CheckBadgeIcon className="h-3.5 w-3.5" aria-hidden="true" />
                                Verified
                              </span>
                            ) : (
                              <span className="inline-flex rounded-md bg-inset border border-line px-2 py-0.5 text-xs font-medium text-ink-muted">
                                Unverified
                              </span>
                            )}
                          </td>
                          <td className="px-4 py-3">
                            <span
                              className={`inline-flex rounded-md border px-2 py-0.5 text-xs font-semibold capitalize ${
                                STATUS_BADGES[r.status] ||
                                'bg-inset text-ink-secondary border-line'
                              }`}
                            >
                              {r.status.replace(/_/g, ' ')}
                            </span>
                          </td>
                          <td className="px-4 py-3 text-xs text-ink-muted">
                            <TimeDisplay value={r.created_at} />
                          </td>
                          <td className={`px-4 py-3 text-xs ${isOverdue(r) ? 'font-semibold text-clay-ink' : 'text-ink-muted'}`}>
                            {isOverdue(r) && 'Overdue: '}
                            <TimeDisplay value={r.due_at} fallback="Answered" />
                          </td>
                          <td className="px-4 py-3 text-right">
                            <button
                              type="button"
                              onClick={() => openDsrDetail(r.id)}
                              className="wlm-pressable rounded-lg bg-accent-soft hover:bg-accent-soft-hover border border-accent-border px-3 py-1.5 text-xs font-semibold text-accent-ink"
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

              {dsrTotal > PAGE_SIZE && (
                <div className="flex items-center justify-between px-4 sm:px-5 py-3 bg-inset/35 text-xs text-ink-muted">
                  <span className="font-mono tabular-nums">
                    Showing {formatNumber(dsrOffset + 1)} to{' '}
                    {formatNumber(Math.min(dsrOffset + PAGE_SIZE, dsrTotal))} of{' '}
                    {formatNumber(dsrTotal)}
                  </span>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      disabled={dsrOffset === 0 || loading}
                      onClick={() => setDsrOffset((o) => Math.max(0, o - PAGE_SIZE))}
                      className="wlm-pressable rounded-lg bg-card hover:bg-hover border border-line disabled:opacity-40 px-3 py-1.5 font-semibold text-ink"
                    >
                      Previous
                    </button>
                    <button
                      type="button"
                      disabled={dsrOffset + PAGE_SIZE >= dsrTotal || loading}
                      onClick={() => setDsrOffset((o) => o + PAGE_SIZE)}
                      className="wlm-pressable rounded-lg bg-card hover:bg-hover border border-line disabled:opacity-40 px-3 py-1.5 font-semibold text-ink"
                    >
                      Next
                    </button>
                  </div>
                </div>
              )}
            </div>
          </div>
        )}

        {tab === 'archive' && (
          <div
            id={`${fieldId}-panel-archive`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-archive`}
          >
            <div className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line">
              <div className="bg-inset/40 px-4 sm:px-5 py-3.5 flex flex-wrap items-center justify-between gap-2">
                <p className="text-xs text-ink-secondary leading-relaxed max-w-3xl">
                  Finalized requests older than the archive threshold are moved here with an
                  anonymized user hash (no Discord IDs, usernames, or notes).
                </p>
                <span className="font-mono text-xs text-ink-muted tabular-nums shrink-0">
                  {formatNumber(archiveTotal)} {archiveTotal === 1 ? 'entry' : 'entries'}
                </span>
              </div>

              <div className="bg-card overflow-x-auto">
                <table className="min-w-full divide-y divide-line text-sm">
                  <thead className="bg-inset/55 font-mono text-[11px] uppercase tracking-[0.08em] text-ink-muted">
                    <tr>
                      <th className="px-4 py-3 text-left">Original ID</th>
                      <th className="px-4 py-3 text-left">User Hash (HMAC)</th>
                      <th className="px-4 py-3 text-left">Type</th>
                      <th className="px-4 py-3 text-left">Outcome</th>
                      <th className="px-4 py-3 text-left">Verified</th>
                      <th className="px-4 py-3 text-left">Archived</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-line">
                    {loading && archive.length === 0 ? (
                      <tr>
                        <td colSpan={6} className="px-4 py-10 text-center text-ink-muted">
                          Loading archived compliance entries...
                        </td>
                      </tr>
                    ) : archive.length === 0 ? (
                      <tr>
                        <td colSpan={6} className="px-4 py-10 text-center text-ink-muted">
                          No archived compliance entries yet.
                        </td>
                      </tr>
                    ) : (
                      archive.map((row) => (
                        <tr key={row.id} className="hover:bg-hover/60 transition-colors">
                          <td className="px-4 py-3 font-mono text-xs text-ink-secondary tabular-nums">
                            #{row.original_dsr_id}
                          </td>
                          <td className="px-4 py-3 font-mono text-xs text-ink-muted">
                            {row.user_id_hash.slice(0, 16)}...
                          </td>
                          <td className="px-4 py-3 text-ink font-medium capitalize">
                            {row.request_type}
                          </td>
                          <td className="px-4 py-3 text-ink-secondary capitalize">
                            {row.final_status}
                          </td>
                          <td className="px-4 py-3 text-xs text-ink-secondary">
                            {row.identity_verified ? 'Yes' : 'No'}
                          </td>
                          <td className="px-4 py-3 text-xs text-ink-muted">
                            <TimeDisplay value={row.archived_at} />
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>

              {archiveTotal > PAGE_SIZE && (
                <div className="flex items-center justify-between px-4 sm:px-5 py-3 bg-inset/35 text-xs text-ink-muted">
                  <span className="font-mono tabular-nums">
                    Showing {formatNumber(archiveOffset + 1)} to{' '}
                    {formatNumber(Math.min(archiveOffset + PAGE_SIZE, archiveTotal))} of{' '}
                    {formatNumber(archiveTotal)}
                  </span>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      disabled={archiveOffset === 0 || loading}
                      onClick={() => setArchiveOffset((o) => Math.max(0, o - PAGE_SIZE))}
                      className="wlm-pressable rounded-lg bg-card hover:bg-hover border border-line disabled:opacity-40 px-3 py-1.5 font-semibold text-ink"
                    >
                      Previous
                    </button>
                    <button
                      type="button"
                      disabled={archiveOffset + PAGE_SIZE >= archiveTotal || loading}
                      onClick={() => setArchiveOffset((o) => o + PAGE_SIZE)}
                      className="wlm-pressable rounded-lg bg-card hover:bg-hover border border-line disabled:opacity-40 px-3 py-1.5 font-semibold text-ink"
                    >
                      Next
                    </button>
                  </div>
                </div>
              )}
            </div>
          </div>
        )}

        {tab === 'settings' && (
          <div
            id={`${fieldId}-panel-settings`}
            role="tabpanel"
            aria-labelledby={`${fieldId}-tab-settings`}
          >
            <div className="wlm-ledger rounded-xl overflow-hidden grid grid-cols-1 lg:grid-cols-2 divide-y lg:divide-y-0 lg:divide-x divide-line bg-card">
              <form onSubmit={handleSaveSettings} className="p-6 space-y-5">
                <div>
                  <h2 className="font-display text-lg font-bold text-ink">
                    Privacy &amp; Retention Settings
                  </h2>
                </div>

                <div>
                  <label
                    htmlFor={`${fieldId}-dsr-url`}
                    className="block text-sm font-medium text-ink mb-1.5"
                  >
                    Public Data Request URL (shown in moderation DMs)
                  </label>
                  <input
                    id={`${fieldId}-dsr-url`}
                    type="url"
                    value={settingsForm.public_dsr_url}
                    onChange={(e) =>
                      setSettingsForm((prev) => ({ ...prev, public_dsr_url: e.target.value }))
                    }
                    placeholder="https://bot.example.com/privacy/request"
                    className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-sm text-ink placeholder:text-ink-muted"
                  />
                  <p className="text-xs text-ink-muted mt-1.5 leading-relaxed">
                    Included as a plain-English &ldquo;Your data rights&rdquo; footer on timeout,
                    kick, and ban DMs.
                  </p>
                </div>

                <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                  <div>
                    <label
                      htmlFor={`${fieldId}-retention-days`}
                      className="block text-sm font-medium text-ink mb-1.5"
                    >
                      General Retention Window (days)
                    </label>
                    <input
                      id={`${fieldId}-retention-days`}
                      type="number"
                      min={30}
                      max={3650}
                      value={settingsForm.retention_days}
                      onChange={(e) =>
                        setSettingsForm((prev) => ({ ...prev, retention_days: e.target.value }))
                      }
                      className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-sm font-mono text-ink"
                    />
                  </div>
                  <div>
                    <label
                      htmlFor={`${fieldId}-archive-days`}
                      className="block text-sm font-medium text-ink mb-1.5"
                    >
                      Archive Finalized DSRs After (days)
                    </label>
                    <input
                      id={`${fieldId}-archive-days`}
                      type="number"
                      min={7}
                      max={3650}
                      value={settingsForm.dsr_archive_days}
                      onChange={(e) =>
                        setSettingsForm((prev) => ({ ...prev, dsr_archive_days: e.target.value }))
                      }
                      className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-sm font-mono text-ink"
                    />
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-3 pt-1">
                  <button
                    type="submit"
                    disabled={busy}
                    className="wlm-pressable rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-60 px-4 py-2 text-sm font-semibold text-on-accent"
                  >
                    {busy ? 'Saving...' : 'Save Privacy Settings'}
                  </button>
                  {settings?.updated_at && (
                    <p className="text-xs text-ink-muted">
                      Last saved <TimeDisplay value={settings.updated_at} />
                    </p>
                  )}
                </div>
              </form>

              <div className="p-6 space-y-5 bg-inset/25">
                <div>
                  <h2 className="font-display text-lg font-bold text-ink">
                    Daily Retention Sweep
                  </h2>
                </div>

                <p className="text-sm text-ink-secondary leading-relaxed">
                  Runs automatically once every 24 hours to archive old finalized data requests
                  (verifying each archived record before removing the original), anonymize old
                  lifted opt-outs and revoked consents, and prune expired sessions, logs, and
                  channel-health snapshots.
                </p>

                <button
                  type="button"
                  disabled={busy}
                  onClick={() => setConfirmRetention(true)}
                  className="wlm-pressable rounded-lg bg-ochre-fill hover:opacity-90 disabled:opacity-60 px-4 py-2 text-sm font-semibold text-on-accent"
                >
                  {busy ? 'Running Sweep...' : 'Run Retention Sweep Now'}
                </button>

                {retentionReport && (
                  <dl className="rounded-xl bg-card border border-line divide-y divide-line text-xs">
                    {retentionReport.dsr_archive_skipped_missing_secret && (
                      <div className="px-4 py-2.5 bg-ochre-bg text-ochre-ink font-medium">
                        Data request compliance archiving was skipped because{' '}
                        <code className="font-mono">PRIVACY_ARCHIVE_HASH_SECRET</code> (32+ chars)
                        is not configured; operational cleanup steps still completed.
                      </div>
                    )}
                    {[
                      ['Data requests archived', retentionReport.dsrs_archived],
                      [
                        'Abandoned data requests closed (>90d)',
                        retentionReport.abandoned_dsrs_scrubbed,
                      ],
                      [
                        'Data requests skipped (archive mismatch)',
                        retentionReport.dsrs_skipped_integrity,
                      ],
                      [
                        'Old lifted opt-outs anonymized',
                        retentionReport.lifted_restrictions_anonymized,
                      ],
                      [
                        'Old revoked consents anonymized',
                        retentionReport.revoked_consents_scrubbed,
                      ],
                      ['Expired sessions pruned', retentionReport.stale_sessions_pruned],
                      [
                        'Old channel-health snapshots pruned',
                        retentionReport.sam_history_pruned,
                      ],
                      ['Expired Goose ammo pruned', retentionReport.goose_arsenal_pruned],
                      ['Old Goose activity pruned', retentionReport.goose_activity_pruned],
                      [
                        'Old Goose event records anonymized',
                        retentionReport.goose_records_anonymized,
                      ],
                      [
                        'Expired donation verification codes pruned',
                        retentionReport.donation_challenges_pruned,
                      ],
                      [
                        'Old donation webhook & sync logs pruned',
                        retentionReport.donation_logs_pruned,
                      ],
                      [
                        'Revoked donor links pruned',
                        retentionReport.revoked_donor_links_pruned,
                      ],
                      [
                        'Old scheduled announcements pruned',
                        retentionReport.scheduled_messages_pruned,
                      ],
                      ['Old birthday logs pruned', retentionReport.birthday_logs_pruned],
                      ['Old XP history rows pruned', retentionReport.xp_ledger_pruned],
                      ['Old check-in DM records pruned', retentionReport.checkin_dms_pruned],
                      [
                        'Completed welcome queue rows pruned',
                        retentionReport.welcome_queue_pruned,
                      ],
                      [
                        'Old safety flag abuse events pruned',
                        retentionReport.flag_abuse_events_pruned,
                      ],
                      ['Old admin audit logs pruned', retentionReport.admin_audit_logs_pruned],
                      [
                        'Self-erasure compliance logs anonymized',
                        retentionReport.self_erasure_logs_pseudonymized,
                      ],
                    ].map(([label, val]) => (
                      <div key={label} className="px-4 py-2.5 flex items-center justify-between gap-3">
                        <dt className="text-ink-secondary">{label}</dt>
                        <dd className="font-mono font-bold text-ink tabular-nums">
                          {formatNumber(val ?? 0)}
                        </dd>
                      </div>
                    ))}
                  </dl>
                )}
              </div>
            </div>
          </div>
        )}
      </div>

      {/* DSR Detail Modal */}
      {selectedDsr && (
        <ModalPortal>
          <div
            className="fixed inset-0 z-50 flex items-center justify-center p-4 backdrop-blur-[2px]"
            style={{ backgroundColor: 'var(--scrim)' }}
            role="dialog"
            aria-modal="true"
            aria-labelledby="privacy-dsr-modal-title"
            onClick={(e) => {
              if (e.target === e.currentTarget) closeDsrModal();
            }}
          >
          <div
            ref={modalRef}
            tabIndex={-1}
            className="wlm-popover rounded-2xl max-w-2xl w-full max-h-[90vh] overflow-y-auto divide-y divide-line focus:outline-none"
          >
            <div className="px-6 py-4 flex items-start justify-between gap-4 bg-card">
              <div>
                <h2
                  id="privacy-dsr-modal-title"
                  className="font-display text-lg font-bold text-ink"
                >
                  Data Request #{selectedDsr.id} · {selectedDsr.request_type_label}
                </h2>
                <p className="text-xs text-ink-muted font-mono mt-0.5">
                  User ID: {selectedDsr.discord_user_id}
                  {selectedDsr.discord_username ? ` (@${selectedDsr.discord_username})` : ''}
                </p>
              </div>
              <button
                type="button"
                disabled={busy}
                onClick={closeDsrModal}
                className="wlm-pressable text-ink-muted hover:text-ink hover:bg-hover p-1.5 rounded-lg disabled:opacity-40"
                aria-label="Close modal"
              >
                <XMarkIcon className="h-5 w-5" aria-hidden="true" />
              </button>
            </div>

            {selectedDsr.requester_notes && (
              <div className="px-6 py-4 bg-inset/35 text-sm text-ink">
                <p className="font-mono text-[11px] font-semibold uppercase tracking-[0.08em] text-ink-muted mb-1">
                  Requester Notes
                </p>
                <p className="whitespace-pre-wrap text-ink-secondary leading-relaxed">
                  {selectedDsr.requester_notes}
                </p>
              </div>
            )}

            {/* Step 1: Identity Verification */}
            <div className="px-6 py-4 bg-card flex flex-wrap items-center justify-between gap-3">
              <div>
                <p className="text-sm font-semibold text-ink">1. Identity Verification</p>
                <p className="text-xs text-ink-muted mt-0.5">
                  {selectedDsr.identity_verified
                    ? 'Verified. Exports and erasure actions are unlocked.'
                    : 'Confirm the requester owns this Discord account before exporting or deleting data.'}
                </p>
              </div>
              {selectedDsr.identity_verified ? (
                <span className="inline-flex items-center gap-1.5 rounded-md bg-sage-bg border border-sage-border px-3 py-1 text-xs font-semibold text-sage-ink">
                  <CheckBadgeIcon className="h-4 w-4" aria-hidden="true" />
                  Verified
                </span>
              ) : (
                <button
                  type="button"
                  disabled={busy}
                  onClick={handleVerifyIdentity}
                  className="wlm-pressable rounded-lg bg-sage-fill hover:opacity-90 disabled:opacity-60 px-3.5 py-2 text-xs font-semibold text-on-accent"
                >
                  Mark Identity Verified
                </button>
              )}
            </div>

            {/* Step 2: Export */}
            <div className="px-6 py-4 bg-card space-y-3">
              <div>
                <p className="text-sm font-semibold text-ink">2. Subject Data Export</p>
                <p className="text-xs text-ink-muted mt-0.5">
                  Downloads a member-safe export (internal staff notes omitted) and writes an
                  accountability log entry.
                </p>
              </div>
              <div className="flex flex-wrap gap-2">
                <button
                  type="button"
                  disabled={busy || !selectedDsr.identity_verified}
                  onClick={() => handleAdminExport('json')}
                  className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-on-accent"
                >
                  <ArrowDownTrayIcon className="h-4 w-4" aria-hidden="true" />
                  Export JSON
                </button>
                <button
                  type="button"
                  disabled={busy || !selectedDsr.identity_verified}
                  onClick={() => handleAdminExport('csv')}
                  className="wlm-pressable inline-flex items-center gap-1.5 rounded-lg bg-canvas hover:bg-hover border border-line disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-ink"
                >
                  <ArrowDownTrayIcon className="h-4 w-4" aria-hidden="true" />
                  Export CSV
                </button>
              </div>
            </div>

            {/* Step 3: Erasure Workflow (only for erasure DSRs) */}
            {selectedDsr.request_type === 'erasure' &&
              selectedDsr.status !== 'completed' &&
              selectedDsr.status !== 'rejected' && (
                <div className="px-6 py-4 bg-clay-bg/50 space-y-3">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div>
                      <p className="text-sm font-semibold text-clay-ink">3. Execute Erasure</p>
                      <p className="text-xs text-ink-secondary mt-0.5">
                        Erasure requests can only be completed by running this erasure workflow.
                      </p>
                    </div>
                    <button
                      type="button"
                      disabled={busy || !selectedDsr.identity_verified}
                      onClick={handlePreviewErasure}
                      className="wlm-pressable rounded-lg bg-clay-fill hover:opacity-90 disabled:opacity-50 px-3 py-1.5 text-xs font-semibold text-on-accent"
                    >
                      Preview Impact
                    </button>
                  </div>
                  {erasurePreview && (
                    <div className="rounded-xl bg-card border border-clay-border p-4 text-xs text-ink-secondary space-y-2">
                      <p>
                        <strong className="text-ink">
                          Delete ({formatNumber(erasurePreview.total_deleted)}):
                        </strong>{' '}
                        {formatSteps(erasurePreview.steps, ['hard_delete'])}
                      </p>
                      <p>
                        <strong className="text-ink">
                          Anonymize ({formatNumber(erasurePreview.total_anonymized)}):
                        </strong>{' '}
                        {formatSteps(erasurePreview.steps, ['anonymize', 'sentinel'])}
                      </p>
                      <p>
                        <strong className="text-ink">
                          Exempt Safety Records ({formatNumber(erasurePreview.total_exempt)}):
                        </strong>{' '}
                        {formatSteps(erasurePreview.steps, ['exempt'])}
                      </p>
                      {(erasurePreview.steps || []).some(
                        (s) => s.action === 'retained_shared_network' && s.row_count > 0
                      ) && (
                        <p className="text-accent-ink">
                          <strong>Retained (Shared Community Network):</strong>{' '}
                          {formatSteps(erasurePreview.steps, ['retained_shared_network'])}. Use the
                          Bot Owner Network Erasure tool or member all-servers deletion to erase
                          shared network records.
                        </p>
                      )}
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => setConfirmExecute(true)}
                        className="wlm-pressable mt-1 inline-flex items-center gap-1.5 rounded-lg bg-clay-fill hover:opacity-90 px-3.5 py-2 text-xs font-semibold text-on-accent"
                      >
                        <TrashIcon className="h-4 w-4" aria-hidden="true" />
                        Execute Permanent Erasure
                      </button>
                    </div>
                  )}
                </div>
              )}

            {/* Status & Admin Notes */}
            <div className="px-6 py-4 bg-card space-y-4">
              {isCompletedErasure && (
                <div className="rounded-lg bg-sage-bg border border-sage-border px-3.5 py-2.5 text-xs text-sage-ink">
                  This erasure request has been finalized via the Execute Erasure workflow and is
                  now read-only.
                </div>
              )}
              <div className="grid grid-cols-1 sm:grid-cols-2 gap-3">
                <div>
                  <label
                    htmlFor={`${fieldId}-dsr-status`}
                    className="block text-xs font-semibold text-ink-secondary mb-1.5"
                  >
                    Status
                  </label>
                  <select
                    id={`${fieldId}-dsr-status`}
                    value={statusDraft}
                    onChange={(e) => setStatusDraft(e.target.value)}
                    disabled={
                      selectedDsr.status === 'completed' || selectedDsr.status === 'rejected'
                    }
                    className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-sm text-ink disabled:opacity-60"
                  >
                    <option value="pending">Pending</option>
                    <option value="in_progress">In Progress</option>
                    {(selectedDsr.request_type !== 'erasure' ||
                      selectedDsr.status === 'completed') && (
                      <option value="completed">Completed</option>
                    )}
                    <option value="rejected">Rejected</option>
                  </select>
                </div>
              </div>
              <div>
                <label
                  htmlFor={`${fieldId}-dsr-notes`}
                  className="block text-xs font-semibold text-ink-secondary mb-1.5"
                >
                  Internal Admin Notes (never exported to members)
                </label>
                <textarea
                  id={`${fieldId}-dsr-notes`}
                  rows={3}
                  value={noteDraft}
                  disabled={isCompletedErasure}
                  onChange={(e) => setNoteDraft(e.target.value)}
                  className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 text-sm text-ink disabled:opacity-60"
                />
              </div>
              <div className="flex justify-end gap-2 pt-1">
                <button
                  type="button"
                  disabled={busy}
                  onClick={closeDsrModal}
                  className="wlm-pressable rounded-lg bg-inset hover:bg-hover border border-line disabled:opacity-50 px-4 py-2 text-xs font-semibold text-ink"
                >
                  Close
                </button>
                {!isCompletedErasure && (
                  <button
                    type="button"
                    disabled={busy}
                    onClick={handleSaveDsr}
                    className="wlm-pressable rounded-lg bg-accent hover:bg-accent-hover disabled:opacity-60 px-4 py-2 text-xs font-semibold text-on-accent"
                  >
                    Save Changes
                  </button>
                )}
              </div>
            </div>
          </div>
          </div>
        </ModalPortal>
      )}

      <StepUpConfirmModal
        open={confirmExecute}
        actionType="privacy_erasure"
        targetId={selectedDsr ? String(selectedDsr.id) : ''}
        variant="danger"
        title="Execute Permanent Personal Data Erasure?"
        description="This permanently deletes the member's progression, games, votes, and sessions, redacts or anonymizes their community posts, and marks this data request completed. This cannot be undone."
        consequences={
          erasurePreview
            ? [
                `${formatNumber(erasurePreview.total_deleted)} personal record(s) will be permanently deleted.`,
                `${formatNumber(erasurePreview.total_anonymized)} community record(s) will be redacted or anonymized.`,
                `${formatNumber(erasurePreview.total_exempt)} legal or safety record(s) will remain retained as exempt.`,
              ]
            : []
        }
        confirmLabel="Execute Erasure"
        cancelLabel="Cancel"
        busy={busy}
        onConfirm={handleExecuteErasure}
        onCancel={() => {
          if (!busy) setConfirmExecute(false);
        }}
      />

      <ConfirmDialog
        open={confirmRetention}
        variant="warning"
        title="Run Retention Cleanup Sweep Now?"
        description="This archives finalized data requests past the archive window, anonymizes old lifted opt-outs and revoked consents, and prunes expired sessions, logs, and channel-health snapshots."
        confirmLabel="Run Sweep"
        cancelLabel="Cancel"
        busy={busy}
        onConfirm={handleRunRetention}
        onCancel={() => {
          if (!busy) setConfirmRetention(false);
        }}
      />
    </PageGuideLayout>
  );
}
