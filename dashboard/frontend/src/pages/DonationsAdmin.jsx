import React, { useCallback, useEffect, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import {
  ArrowPathIcon,
  ArrowTopRightOnSquareIcon,
  CheckBadgeIcon,
  ClipboardDocumentIcon,
  Cog6ToothIcon,
  GlobeAltIcon,
  HeartIcon,
  LinkIcon,
  MagnifyingGlassIcon,
  PlusIcon,
  ShieldCheckIcon,
  XCircleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import { apiFetch, isAbortError, withGuildQuery } from '../api';
import { useAbortableRequest } from '../hooks/useAbortableRequest';
import { useGuilds } from '../context/GuildContext';
import { useGuildMetadata } from '../context/GuildMetadataContext';
import { useDossier } from '../context/DossierContext';
import { useToast } from '../context/ToastContext';
import { formatNumber, safeHttpsUrl } from '../utils/format';
import PageGuideLayout from '../components/PageGuideLayout';
import ConfirmDialog from '../components/ConfirmDialog';
import TimeDisplay from '../components/TimeDisplay';
import { useModalEscape } from '../components/modalStack';

const PAGE_SIZE = 20;

const LINK_STATUS_BADGES = {
  verified: { label: '✓ Verified', cls: 'bg-emerald-500/15 text-emerald-300 border-emerald-500/40' },
  pending: { label: '⏳ Pending', cls: 'bg-amber-500/15 text-amber-300 border-amber-500/40' },
  revoked: { label: '✕ Revoked', cls: 'bg-rose-500/15 text-rose-300 border-rose-500/40' },
  expired: { label: '• Expired', cls: 'bg-gray-600/30 text-gray-300 border-gray-500/40' },
};

const WEBHOOK_STATUS_BADGES = {
  processed: { label: 'Processed', cls: 'bg-emerald-500/15 text-emerald-300 border-emerald-500/40' },
  duplicate: { label: 'Duplicate', cls: 'bg-sky-500/15 text-sky-300 border-sky-500/40' },
  ignored: { label: 'Ignored', cls: 'bg-gray-600/30 text-gray-300 border-gray-500/40' },
  invalid_signature: { label: 'Invalid Signature', cls: 'bg-rose-500/15 text-rose-300 border-rose-500/40' },
  failed: { label: 'Failed', cls: 'bg-red-500/20 text-red-300 border-red-500/50' },
};

const RUN_STATUS_BADGES = {
  ok: { label: 'OK', cls: 'bg-emerald-500/15 text-emerald-300 border-emerald-500/40' },
  drift_detected: { label: 'Drift Detected', cls: 'bg-amber-500/15 text-amber-300 border-amber-500/40' },
  skipped_unconfigured: { label: 'Skipped (Unconfigured)', cls: 'bg-gray-600/30 text-gray-300 border-gray-500/40' },
  failed: { label: 'Failed', cls: 'bg-red-500/20 text-red-300 border-red-500/50' },
};

function formatHumanLabel(value) {
  if (!value) return '—';
  return String(value)
    .replace(/_/g, ' ')
    .replace(/\b\w/g, (ch) => ch.toUpperCase());
}

function formatWebhookDetail(raw) {
  if (raw == null || raw === '') return '—';
  let parsed = raw;
  if (typeof raw === 'string') {
    const trimmed = raw.trim();
    if (!trimmed || trimmed === '{}') return '—';
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      return trimmed;
    }
  }
  if (!parsed || typeof parsed !== 'object') {
    return String(parsed);
  }
  if (Array.isArray(parsed)) {
    return parsed.length > 0 ? parsed.map(String).join(', ') : '—';
  }
  const entries = Object.entries(parsed).filter(([, v]) => v !== null && v !== undefined && v !== '');
  if (entries.length === 0) return '—';
  if (entries.length === 1 && ['message', 'reason', 'error', 'detail'].includes(entries[0][0])) {
    return String(entries[0][1]);
  }
  return entries
    .map(([k, v]) => {
      const label = formatHumanLabel(k);
      const val = typeof v === 'object' ? JSON.stringify(v) : String(v);
      return `${label}: ${val}`;
    })
    .join(' · ');
}

function formatCurrency(cents, currency = 'USD') {
  const value = (Number(cents) || 0) / 100;
  try {
    return new Intl.NumberFormat('en-US', {
      style: 'currency',
      currency: currency || 'USD',
    }).format(value);
  } catch {
    return `$${value.toFixed(2)}`;
  }
}

function StatusPill({ ok, okLabel, warnLabel }) {
  return (
    <span
      className={`inline-flex items-center rounded-full border px-2.5 py-0.5 text-xs font-semibold ${
        ok
          ? 'bg-emerald-500/15 text-emerald-300 border-emerald-500/40'
          : 'bg-amber-500/15 text-amber-300 border-amber-500/40'
      }`}
    >
      {ok ? `✓ ${okLabel}` : `! ${warnLabel}`}
    </span>
  );
}

export default function DonationsAdmin() {
  const toast = useToast();
  const { activeGuild, connectedGuilds, primaryGuildId, isBotOwner } = useGuilds();
  const { channels, roles, guildId, botConnected } = useGuildMetadata();
  const { openDossier } = useDossier();

  const activeGuildId = activeGuild?.guild_id ?? null;
  const activeGuildIsPrimary = Boolean(activeGuild?.is_primary);
  const initialSecondaryOnly = Boolean(activeGuildId && !activeGuildIsPrimary && !isBotOwner);
  const [ledgerRestricted, setLedgerRestricted] = useState(initialSecondaryOnly);
  const [tab, setTab] = useState(initialSecondaryOnly ? 'settings' : 'links'); // 'links' | 'sync' | 'settings'
  const [overview, setOverview] = useState(null);
  const [loadingOverview, setLoadingOverview] = useState(true);
  const [settingsError, setSettingsError] = useState(null);

  // Links tab state
  const [statusFilter, setStatusFilter] = useState('all');
  const [searchInput, setSearchInput] = useState('');
  const [searchApplied, setSearchApplied] = useState('');
  const [linksPage, setLinksPage] = useState(1);
  const [linksData, setLinksData] = useState({ links: [], total: 0 });
  const [loadingLinks, setLoadingLinks] = useState(!initialSecondaryOnly);

  // Create link modal state
  const [createOpen, setCreateOpen] = useState(false);
  const [memberQuery, setMemberQuery] = useState('');
  const [memberMatches, setMemberMatches] = useState([]);
  const [createMemberId, setCreateMemberId] = useState('');
  const [createEmail, setCreateEmail] = useState('');
  const [createAutoVerify, setCreateAutoVerify] = useState(true);
  const [creatingLink, setCreatingLink] = useState(false);
  const skipNextMemberSearchRef = useRef(false);

  useModalEscape(createOpen, () => setCreateOpen(false), creatingLink);

  // Verify / Revoke confirm dialog state
  const [verifyTarget, setVerifyTarget] = useState(null);
  const [revokeTarget, setRevokeTarget] = useState(null);
  const [revokeReason, setRevokeReason] = useState('');
  const [mutatingLink, setMutatingLink] = useState(false);

  // Sync & Webhooks tab state
  const [webhooksPage, setWebhooksPage] = useState(1);
  const [webhooksData, setWebhooksData] = useState({ events: [], total: 0 });
  const [recordsPage, setRecordsPage] = useState(1);
  const [reconcileData, setReconcileData] = useState({ runs: [], records: [], total_records: 0 });
  const [loadingSync, setLoadingSync] = useState(false);
  const [runningSync, setRunningSync] = useState(false);

  // Settings tab state
  const [settingsForm, setSettingsForm] = useState({
    enabled: true,
    donation_url: 'https://givebutter.com/wlmn',
    supporter_role_id: '',
    alert_channel_id: '',
    self_service_claim_enabled: true,
    auto_revoke_on_refund: true,
    send_confirmation_dm: true,
    code_ttl_minutes: 15,
    max_verify_attempts: 5,
  });
  const [savingSettings, setSavingSettings] = useState(false);
  const overviewGuard = useAbortableRequest();
  const linksGuard = useAbortableRequest();
  const syncGuard = useAbortableRequest();
  const memberSearchGuard = useAbortableRequest();

  const applySettingsDto = useCallback((cfg) => {
    setSettingsForm({
      enabled: Boolean(cfg.enabled),
      donation_url: cfg.donation_url || 'https://givebutter.com/wlmn',
      supporter_role_id: cfg.supporter_role_id || '',
      alert_channel_id: cfg.alert_channel_id || '',
      self_service_claim_enabled: Boolean(cfg.self_service_claim_enabled),
      auto_revoke_on_refund: Boolean(cfg.auto_revoke_on_refund),
      send_confirmation_dm: Boolean(cfg.send_confirmation_dm),
      code_ttl_minutes: Number(cfg.code_ttl_minutes) || 15,
      max_verify_attempts: Number(cfg.max_verify_attempts) || 5,
    });
  }, []);

  const loadOverview = useCallback(async () => {
    const { signal, isCurrent } = overviewGuard.begin();
    setLoadingOverview(true);
    setSettingsError(null);
    const knownSecondaryOnly = Boolean(activeGuildId && !activeGuildIsPrimary && !isBotOwner);
    try {
      const cfg = await apiFetch('/api/admin/donations/settings', { signal });
      if (!isCurrent()) return;
      applySettingsDto(cfg);

      if (knownSecondaryOnly) {
        setOverview(null);
        setLedgerRestricted(true);
        setTab('settings');
        return;
      }

      try {
        const ov = await apiFetch('/api/admin/donations/overview', { signal });
        if (!isCurrent()) return;
        setOverview(ov);
        setLedgerRestricted(false);
      } catch (ovErr) {
        if (isAbortError(ovErr) || !isCurrent()) return;
        if (ovErr.status === 403 && ovErr.code === 'primary_guild_admin_required') {
          setOverview(null);
          setLedgerRestricted(true);
          setTab('settings');
        } else {
          throw ovErr;
        }
      }
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setSettingsError(err.message || 'Could not load donation settings right now.');
      toast.error(err.message || 'Could not load donation overview.');
    } finally {
      if (isCurrent()) setLoadingOverview(false);
    }
  }, [activeGuildId, activeGuildIsPrimary, isBotOwner, applySettingsDto, toast, overviewGuard]);

  const loadLinks = useCallback(async () => {
    if (ledgerRestricted) {
      setLoadingLinks(false);
      return;
    }
    const { signal, isCurrent } = linksGuard.begin();
    setLoadingLinks(true);
    try {
      const params = new URLSearchParams({
        page: String(linksPage),
        limit: String(PAGE_SIZE),
      });
      if (statusFilter !== 'all') params.set('status', statusFilter);
      if (searchApplied.trim()) params.set('search', searchApplied.trim());
      const res = await apiFetch(`/api/admin/donations/links?${params.toString()}`, { signal });
      if (!isCurrent()) return;
      const maxPage = Math.max(1, Math.ceil((res.total || 0) / PAGE_SIZE));
      if (linksPage > maxPage) {
        setLinksPage(maxPage);
        return;
      }
      setLinksData(res);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      if (err.status === 403 && err.code === 'primary_guild_admin_required') {
        setLedgerRestricted(true);
        setTab('settings');
      } else {
        toast.error(err.message || 'Could not load donor links.');
      }
    } finally {
      if (isCurrent()) setLoadingLinks(false);
    }
  }, [ledgerRestricted, linksPage, statusFilter, searchApplied, toast, linksGuard]);

  const loadSyncData = useCallback(async () => {
    if (ledgerRestricted) {
      setLoadingSync(false);
      return;
    }
    const { signal, isCurrent } = syncGuard.begin();
    setLoadingSync(true);
    try {
      const [wh, rec] = await Promise.all([
        apiFetch(`/api/admin/donations/webhooks?page=${webhooksPage}&limit=15`, { signal }),
        apiFetch(`/api/admin/donations/reconciliation?page=${recordsPage}&limit=15`, { signal }),
      ]);
      if (!isCurrent()) return;
      setWebhooksData(wh);
      setReconcileData(rec);
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      if (err.status === 403 && err.code === 'primary_guild_admin_required') {
        setLedgerRestricted(true);
        setTab('settings');
      } else {
        toast.error(err.message || 'Could not load sync & webhook history.');
      }
    } finally {
      if (isCurrent()) setLoadingSync(false);
    }
  }, [ledgerRestricted, webhooksPage, recordsPage, toast, syncGuard]);

  useEffect(() => {
    loadOverview();
  }, [loadOverview]);

  useEffect(() => {
    if (!ledgerRestricted) {
      loadLinks();
    }
  }, [ledgerRestricted, loadLinks]);

  useEffect(() => {
    if (!ledgerRestricted && tab === 'sync') {
      loadSyncData();
    }
  }, [ledgerRestricted, tab, loadSyncData]);

  // Member search autocomplete inside the Create Donor Link modal
  useEffect(() => {
    if (!createOpen) {
      memberSearchGuard.abort();
      return undefined;
    }
    if (skipNextMemberSearchRef.current) {
      skipNextMemberSearchRef.current = false;
      setMemberMatches([]);
      return undefined;
    }
    const q = memberQuery.trim();
    if (q.length < 2) {
      memberSearchGuard.abort();
      setMemberMatches([]);
      return undefined;
    }
    const timer = window.setTimeout(async () => {
      const { signal, isCurrent } = memberSearchGuard.begin();
      try {
        const res = await apiFetch(`/api/members?q=${encodeURIComponent(q)}&limit=8`, { signal });
        if (!isCurrent()) return;
        setMemberMatches(res.members || []);
      } catch (err) {
        if (isAbortError(err) || !isCurrent()) return;
        setMemberMatches([]);
      }
    }, 250);
    return () => {
      window.clearTimeout(timer);
      memberSearchGuard.abort();
    };
  }, [createOpen, memberQuery, memberSearchGuard]);

  const handleCreateLink = async (e) => {
    e.preventDefault();
    const memberId = (createMemberId || '').trim();
    if (!memberId) {
      toast.error('Please pick a Discord member or enter their user ID.');
      return;
    }
    if (!createEmail.trim().includes('@')) {
      toast.error('Please enter a valid donor email address.');
      return;
    }
    setCreatingLink(true);
    try {
      const res = await apiFetch('/api/admin/donations/links', {
        method: 'POST',
        body: JSON.stringify({
          member_id: memberId,
          donor_email: createEmail.trim(),
          auto_verify: createAutoVerify,
        }),
      });
      toast.success(res.message || 'Donor link saved.');
      setCreateOpen(false);
      setCreateMemberId('');
      setMemberQuery('');
      setMemberMatches([]);
      setCreateEmail('');
      setCreateAutoVerify(true);
      await Promise.all([loadOverview(), loadLinks()]);
    } catch (err) {
      toast.error(err.message || 'Could not create donor link.');
    } finally {
      setCreatingLink(false);
    }
  };

  const handleConfirmVerify = async () => {
    if (!verifyTarget) return;
    setMutatingLink(true);
    try {
      const res = await apiFetch(`/api/admin/donations/links/${verifyTarget.id}/verify`, {
        method: 'POST',
      });
      toast.success(res.message || 'Donor link verified.');
      setVerifyTarget(null);
      await Promise.all([loadOverview(), loadLinks()]);
    } catch (err) {
      toast.error(err.message || 'Could not verify donor link.');
    } finally {
      setMutatingLink(false);
    }
  };

  const handleConfirmRevoke = async () => {
    if (!revokeTarget) return;
    setMutatingLink(true);
    try {
      const res = await apiFetch(`/api/admin/donations/links/${revokeTarget.id}/revoke`, {
        method: 'POST',
        body: JSON.stringify({ reason: revokeReason.trim() || null }),
      });
      toast.success(res.message || 'Donor link revoked.');
      setRevokeTarget(null);
      setRevokeReason('');
      await Promise.all([loadOverview(), loadLinks()]);
    } catch (err) {
      toast.error(err.message || 'Could not revoke donor link.');
    } finally {
      setMutatingLink(false);
    }
  };

  const handleRunSyncNow = async () => {
    setRunningSync(true);
    try {
      const run = await apiFetch('/api/admin/donations/reconciliation/run', { method: 'POST' });
      if (run.status === 'skipped_unconfigured') {
        toast.info(run.error_message || 'Givebutter API is not configured yet.');
      } else if (run.status === 'failed') {
        toast.error(run.error_message || 'Givebutter reconciliation failed.');
      } else {
        toast.success(
          `Sync complete: ${run.provider_count} transactions fetched, ${run.drift_count} updated, ${run.roles_revoked} role(s) revoked.`
        );
      }
      await Promise.all([loadOverview(), loadLinks(), tab === 'sync' ? loadSyncData() : Promise.resolve()]);
    } catch (err) {
      toast.error(err.message || 'Could not run Givebutter sync.');
    } finally {
      setRunningSync(false);
    }
  };

  const handleSaveSettings = async (e) => {
    e.preventDefault();
    setSavingSettings(true);
    try {
      const saved = await apiFetch('/api/admin/donations/settings', {
        method: 'PUT',
        body: JSON.stringify({
          enabled: Boolean(settingsForm.enabled),
          donation_url: settingsForm.donation_url.trim(),
          supporter_role_id: settingsForm.supporter_role_id || null,
          alert_channel_id: settingsForm.alert_channel_id || null,
          self_service_claim_enabled: settingsForm.self_service_claim_enabled,
          auto_revoke_on_refund: settingsForm.auto_revoke_on_refund,
          send_confirmation_dm: settingsForm.send_confirmation_dm,
          code_ttl_minutes: Number(settingsForm.code_ttl_minutes),
          max_verify_attempts: Number(settingsForm.max_verify_attempts),
        }),
      });
      applySettingsDto(saved);
      toast.success(
        ledgerRestricted
          ? 'Local Supporter role & alert settings saved.'
          : 'Givebutter donation settings saved.'
      );
      if (!ledgerRestricted) {
        await loadOverview();
      }
    } catch (err) {
      toast.error(err.message || 'Could not save donation settings.');
    } finally {
      setSavingSettings(false);
    }
  };

  const copyText = async (value, label) => {
    try {
      await navigator.clipboard.writeText(value);
      toast.success(`Copied ${label} to clipboard.`);
    } catch {
      toast.error(`Could not copy ${label}.`);
    }
  };

  const assignableRoles = (roles || []).filter((r) => !r.managed);
  const textChannels = (channels || []).filter((c) => c.kind === 'text' || c.kind === 'news');
  const supporterRoleMissing = Boolean(
    settingsForm.supporter_role_id &&
      !assignableRoles.some((r) => r.id === settingsForm.supporter_role_id)
  );
  const alertChannelMissing = Boolean(
    settingsForm.alert_channel_id &&
      !textChannels.some((c) => c.id === settingsForm.alert_channel_id)
  );
  const primaryAdminGuild =
    primaryGuildId && primaryGuildId !== guildId
      ? connectedGuilds.find((g) => g.guild_id === primaryGuildId && g.capabilities?.is_admin)
      : null;
  const safeCampaignUrl = safeHttpsUrl(settingsForm.donation_url);
  const stats = overview?.stats;
  const totalLinkPages = Math.max(1, Math.ceil((linksData.total || 0) / PAGE_SIZE));
  const totalWebhookPages = Math.max(1, Math.ceil((webhooksData.total || 0) / 15));
  const totalRecordPages = Math.max(1, Math.ceil((reconcileData.total_records || 0) / 15));

  return (
    <PageGuideLayout
      pageKey="donations"
      title="Supporters & Donations"
      subtitle={
        ledgerRestricted
          ? 'Configure local Discord Supporter role syncing and alerts for this Community Network server.'
          : 'Privacy-first Givebutter donor linking, Supporter role automation, webhooks, and hourly ledger sync.'
      }
      actions={
        <div className="flex flex-wrap items-center gap-2">
          <Link
            to={withGuildQuery('/donate', guildId)}
            target="_blank"
            rel="noopener noreferrer"
            className="inline-flex items-center gap-1.5 rounded-lg bg-gray-800 hover:bg-gray-700 border border-gray-700 px-3 py-2 text-xs font-semibold text-gray-200 transition"
          >
            Member Claim Page
            <ArrowTopRightOnSquareIcon className="h-4 w-4" />
          </Link>
          {!ledgerRestricted && (
            <>
              <button
                type="button"
                onClick={handleRunSyncNow}
                disabled={runningSync}
                className="inline-flex items-center gap-1.5 rounded-lg bg-gray-800 hover:bg-gray-700 border border-gray-700 disabled:opacity-60 px-3 py-2 text-xs font-semibold text-gray-100 transition"
              >
                <ArrowPathIcon className={`h-4 w-4 ${runningSync ? 'animate-spin' : ''}`} />
                {runningSync ? 'Syncing...' : 'Run Givebutter Sync'}
              </button>
              <button
                type="button"
                onClick={() => setCreateOpen(true)}
                className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 hover:bg-indigo-500 px-3.5 py-2 text-xs font-semibold text-white transition"
              >
                <PlusIcon className="h-4 w-4" />
                Link Donor
              </button>
            </>
          )}
        </div>
      }
    >
      <div className="space-y-6">
        {settingsError && (
          <div
            role="alert"
            className="rounded-xl bg-red-950/60 border border-red-700 p-4 text-sm text-red-200 flex flex-wrap items-center justify-between gap-3"
          >
            <span>{settingsError}</span>
            <button
              type="button"
              onClick={loadOverview}
              className="px-3 py-1 rounded-lg text-xs font-semibold bg-clay-fill hover:opacity-90 text-on-accent"
            >
              Retry
            </button>
          </div>
        )}

        {ledgerRestricted ? (
          <div className="rounded-xl bg-indigo-950/40 border border-indigo-600/50 p-4 flex flex-wrap items-start justify-between gap-4 text-xs text-indigo-100">
            <div className="flex items-start gap-3 max-w-2xl">
              <GlobeAltIcon className="h-5 w-5 text-indigo-300 shrink-0 mt-0.5" />
              <div className="space-y-1">
                <p className="text-sm font-semibold text-white">
                  Secondary Server · Local Supporter Settings Only
                </p>
                <p className="text-indigo-200/90 leading-relaxed">
                  Donor records, verification policies, Givebutter webhooks, and ledger sync are
                  managed centrally on your Community Network&apos;s Primary Server. Use this page
                  to enable or pause Supporter perks on this server and choose your local Discord
                  Supporter role, alert channel, and DM preference.
                </p>
              </div>
            </div>
            {primaryAdminGuild && (
              <Link
                to={`/g/${primaryAdminGuild.guild_id}/donations`}
                className="shrink-0 inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 hover:bg-indigo-500 px-3.5 py-2 text-xs font-semibold text-white transition"
              >
                Manage Ledger on {primaryAdminGuild.name}
              </Link>
            )}
          </div>
        ) : (
          <>
            {/* KPI Strip */}
            <div className="grid grid-cols-2 lg:grid-cols-5 gap-3">
              <div className="bg-gray-800 border border-gray-700 rounded-xl p-4">
                <p className="text-xs text-gray-400">Verified Supporters</p>
                <p className="text-2xl font-bold text-emerald-300 mt-1">
                  {loadingOverview ? '—' : formatNumber(stats?.verified_links ?? 0)}
                </p>
              </div>
              <div className="bg-gray-800 border border-gray-700 rounded-xl p-4">
                <p className="text-xs text-gray-400">Pending Links</p>
                <p className="text-2xl font-bold text-amber-300 mt-1">
                  {loadingOverview ? '—' : formatNumber(stats?.pending_links ?? 0)}
                </p>
              </div>
              <div className="bg-gray-800 border border-gray-700 rounded-xl p-4">
                <p className="text-xs text-gray-400">Qualifying Donations</p>
                <p className="text-2xl font-bold text-white mt-1">
                  {loadingOverview ? '—' : formatNumber(stats?.qualifying_donations ?? 0)}
                </p>
              </div>
              <div className="bg-gray-800 border border-gray-700 rounded-xl p-4">
                <p className="text-xs text-gray-400">Recorded Net Total</p>
                <p className="text-2xl font-bold text-amber-200 mt-1">
                  {loadingOverview ? '—' : formatCurrency(stats?.total_net_cents ?? 0)}
                </p>
              </div>
              <div className="bg-gray-800 border border-gray-700 rounded-xl p-4">
                <p className="text-xs text-gray-400">Failed Webhooks (24h)</p>
                <p
                  className={`text-2xl font-bold mt-1 ${
                    (stats?.failed_webhooks_24h ?? 0) > 0 ? 'text-rose-400' : 'text-gray-200'
                  }`}
                >
                  {loadingOverview ? '—' : formatNumber(stats?.failed_webhooks_24h ?? 0)}
                </p>
              </div>
            </div>

            {/* Readiness Banner when any core secret/role is missing */}
            {overview &&
              (!overview.hash_secret_configured ||
                !overview.givebutter_api_configured ||
                !overview.webhook_secret_configured ||
                !overview.supporter_role_id) && (
                <div className="rounded-xl bg-amber-950/35 border border-amber-500/40 p-4 flex flex-wrap items-center justify-between gap-3 text-xs text-amber-100">
                  <div className="space-y-1">
                    <p className="font-semibold text-amber-200">Finish Givebutter setup to unlock full automation</p>
                    <div className="flex flex-wrap gap-2 pt-1">
                      <StatusPill
                        ok={overview.hash_secret_configured}
                        okLabel="Hash Secret"
                        warnLabel="Missing DONATION_CLAIM_HASH_SECRET"
                      />
                      <StatusPill
                        ok={overview.givebutter_api_configured}
                        okLabel="Givebutter API"
                        warnLabel="Missing GIVEBUTTER_API_KEY"
                      />
                      <StatusPill
                        ok={overview.webhook_secret_configured}
                        okLabel="Webhook Secret"
                        warnLabel="Missing GIVEBUTTER_WEBHOOK_SECRET"
                      />
                      <StatusPill
                        ok={overview.email_provider !== 'unconfigured'}
                        okLabel={`Email (${overview.email_provider})`}
                        warnLabel="Email Delivery Unconfigured"
                      />
                      <StatusPill
                        ok={Boolean(overview.supporter_role_id)}
                        okLabel="Supporter Role"
                        warnLabel="Pick Supporter Role"
                      />
                    </div>
                  </div>
                  <button
                    type="button"
                    onClick={() => setTab('settings')}
                    className="rounded-lg bg-amber-500/20 hover:bg-amber-500/30 border border-amber-400/50 px-3 py-1.5 font-semibold text-amber-200"
                  >
                    Open Setup & Settings
                  </button>
                </div>
              )}

            {/* Tabs */}
            <div className="flex flex-wrap gap-2 border-b border-gray-800 pb-3" role="tablist">
              {[
                { id: 'links', label: 'Donor Links', icon: LinkIcon },
                { id: 'sync', label: 'Sync, Ledger & Webhooks', icon: ShieldCheckIcon },
                { id: 'settings', label: 'Settings & Setup', icon: Cog6ToothIcon },
              ].map((t) => (
                <button
                  key={t.id}
                  type="button"
                  role="tab"
                  aria-selected={tab === t.id}
                  onClick={() => setTab(t.id)}
                  className={`inline-flex items-center gap-2 rounded-lg px-4 py-2 text-sm font-medium transition ${
                    tab === t.id
                      ? 'bg-indigo-600/25 text-indigo-200 border border-indigo-500/50'
                      : 'bg-gray-800 text-gray-400 hover:text-white border border-gray-700'
                  }`}
                >
                  <t.icon className="h-4 w-4" />
                  {t.label}
                </button>
              ))}
            </div>
          </>
        )}

        {/* TAB 1: Donor Links */}
        {!ledgerRestricted && tab === 'links' && (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="flex flex-wrap gap-1.5">
                {['all', 'verified', 'pending', 'revoked', 'expired'].map((st) => (
                  <button
                    key={st}
                    type="button"
                    onClick={() => {
                      setStatusFilter(st);
                      setLinksPage(1);
                    }}
                    className={`rounded-full px-3 py-1 text-xs font-semibold capitalize border transition ${
                      statusFilter === st
                        ? 'bg-indigo-600 text-white border-indigo-500'
                        : 'bg-gray-800 text-gray-300 border-gray-700 hover:bg-gray-700'
                    }`}
                  >
                    {st}
                  </button>
                ))}
              </div>
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  setLinksPage(1);
                  setSearchApplied(searchInput);
                }}
                className="flex items-center gap-2"
              >
                <div className="relative">
                  <MagnifyingGlassIcon className="h-4 w-4 text-gray-400 absolute left-3 top-1/2 -translate-y-1/2" />
                  <input
                    type="text"
                    value={searchInput}
                    onChange={(e) => setSearchInput(e.target.value)}
                    placeholder="Search member name, ID, or masked email..."
                    className="rounded-lg bg-gray-800 border border-gray-700 pl-9 pr-3 py-1.5 text-xs text-white placeholder-gray-500 w-64"
                  />
                </div>
                <button
                  type="submit"
                  className="rounded-lg bg-gray-700 hover:bg-gray-600 px-3 py-1.5 text-xs font-semibold text-white"
                >
                  Filter
                </button>
              </form>
            </div>

            <div className="bg-gray-800 border border-gray-700 rounded-xl overflow-hidden">
              <div className="overflow-x-auto">
                <table className="min-w-full divide-y divide-gray-700 text-sm">
                  <thead className="bg-gray-900/70 text-xs uppercase text-gray-400">
                    <tr>
                      <th className="px-4 py-3 text-left">Member</th>
                      <th className="px-4 py-3 text-left">Email (Masked)</th>
                      <th className="px-4 py-3 text-left">Status</th>
                      <th className="px-4 py-3 text-left">Method</th>
                      <th className="px-4 py-3 text-left">Linked / Verified</th>
                      <th className="px-4 py-3 text-right">Actions</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-gray-700/70">
                    {loadingLinks ? (
                      <tr>
                        <td colSpan={6} className="px-4 py-8 text-center text-gray-400">
                          Loading donor links...
                        </td>
                      </tr>
                    ) : linksData.links.length === 0 ? (
                      <tr>
                        <td colSpan={6} className="px-4 py-10 text-center text-gray-400">
                          No donor links match the current filter.
                        </td>
                      </tr>
                    ) : (
                      linksData.links.map((link) => {
                        const badge = LINK_STATUS_BADGES[link.status] || LINK_STATUS_BADGES.expired;
                        return (
                          <tr key={link.id} className="hover:bg-gray-700/40">
                            <td className="px-4 py-3">
                              <button
                                type="button"
                                onClick={() => openDossier(link.member_id)}
                                className="flex items-center gap-2.5 text-left group"
                              >
                                {link.member_avatar_url ? (
                                  <img
                                    src={link.member_avatar_url}
                                    alt=""
                                    className="h-7 w-7 rounded-full object-cover bg-gray-700"
                                  />
                                ) : (
                                  <div className="h-7 w-7 rounded-full bg-indigo-500/20 text-indigo-300 flex items-center justify-center text-xs font-bold">
                                    {(link.member_name || '?')[0]?.toUpperCase()}
                                  </div>
                                )}
                                <div>
                                  <p className="font-medium text-white group-hover:text-indigo-300 transition">
                                    {link.member_name}
                                  </p>
                                  <p className="text-[11px] font-mono text-gray-400">{link.member_id}</p>
                                </div>
                              </button>
                            </td>
                            <td className="px-4 py-3 font-mono text-xs text-gray-200">{link.masked_email}</td>
                            <td className="px-4 py-3">
                              <span className={`inline-flex rounded-full border px-2.5 py-0.5 text-xs font-semibold ${badge.cls}`}>
                                {badge.label}
                              </span>
                              {link.revocation_reason && link.status === 'revoked' && (
                                <p className="text-[11px] text-rose-300/80 mt-1 max-w-xs truncate" title={link.revocation_reason}>
                                  {link.revocation_reason}
                                </p>
                              )}
                            </td>
                            <td className="px-4 py-3 text-xs text-gray-300">
                              {link.verification_method === 'self_service_email' ? 'Self-Service Email' : 'Admin Manual'}
                            </td>
                            <td className="px-4 py-3 text-xs text-gray-300 space-y-0.5">
                              <div>
                                <span className="text-gray-500">Linked:</span> <TimeDisplay value={link.linked_at} />
                              </div>
                              {link.verified_at && (
                                <div>
                                  <span className="text-gray-500">Verified:</span>{' '}
                                  <TimeDisplay value={link.verified_at} />
                                </div>
                              )}
                            </td>
                            <td className="px-4 py-3 text-right">
                              <div className="inline-flex items-center gap-2">
                                {link.status === 'pending' && (
                                  <button
                                    type="button"
                                    onClick={() => setVerifyTarget(link)}
                                    className="inline-flex items-center gap-1 rounded-lg bg-emerald-600/20 hover:bg-emerald-600/35 border border-emerald-500/40 px-2.5 py-1 text-xs font-semibold text-emerald-200"
                                  >
                                    <CheckBadgeIcon className="h-3.5 w-3.5" />
                                    Verify
                                  </button>
                                )}
                                {(link.status === 'pending' || link.status === 'verified') && (
                                  <button
                                    type="button"
                                    onClick={() => {
                                      setRevokeTarget(link);
                                      setRevokeReason('');
                                    }}
                                    className="inline-flex items-center gap-1 rounded-lg bg-rose-600/20 hover:bg-rose-600/35 border border-rose-500/40 px-2.5 py-1 text-xs font-semibold text-rose-200"
                                  >
                                    <XCircleIcon className="h-3.5 w-3.5" />
                                    Revoke
                                  </button>
                                )}
                              </div>
                            </td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
              {totalLinkPages > 1 && (
                <div className="flex items-center justify-between px-4 py-3 bg-gray-900/50 border-t border-gray-700 text-xs text-gray-400">
                  <span>
                    Page {linksPage} of {totalLinkPages} ({formatNumber(linksData.total)} total)
                  </span>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      disabled={linksPage <= 1}
                      onClick={() => setLinksPage((p) => Math.max(1, p - 1))}
                      className="rounded bg-gray-800 hover:bg-gray-700 disabled:opacity-40 px-3 py-1 text-gray-200"
                    >
                      Previous
                    </button>
                    <button
                      type="button"
                      disabled={linksPage >= totalLinkPages}
                      onClick={() => setLinksPage((p) => Math.min(totalLinkPages, p + 1))}
                      className="rounded bg-gray-800 hover:bg-gray-700 disabled:opacity-40 px-3 py-1 text-gray-200"
                    >
                      Next
                    </button>
                  </div>
                </div>
              )}
            </div>
          </div>
        )}

        {/* TAB 2: Sync, Ledger & Webhooks */}
        {!ledgerRestricted && tab === 'sync' && (
          <div className="space-y-6">
            {/* Reconciliation History */}
            <section className="bg-gray-800 border border-gray-700 rounded-xl overflow-hidden">
              <div className="px-5 py-4 border-b border-gray-700 flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h3 className="text-base font-semibold text-white">Reconciliation Runs (Hourly + Manual)</h3>
                  <p className="text-xs text-gray-400">
                    Syncs Givebutter transactions into the hashed ledger and auto-revokes roles on full refunds.
                  </p>
                </div>
                <button
                  type="button"
                  onClick={handleRunSyncNow}
                  disabled={runningSync}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-60 px-3 py-1.5 text-xs font-semibold text-white"
                >
                  <ArrowPathIcon className={`h-3.5 w-3.5 ${runningSync ? 'animate-spin' : ''}`} />
                  {runningSync ? 'Running...' : 'Run Sync Now'}
                </button>
              </div>
              <div className="overflow-x-auto">
                <table className="min-w-full divide-y divide-gray-700 text-xs">
                  <thead className="bg-gray-900/70 uppercase text-gray-400">
                    <tr>
                      <th className="px-4 py-2.5 text-left">Started</th>
                      <th className="px-4 py-2.5 text-left">Trigger</th>
                      <th className="px-4 py-2.5 text-left">Status</th>
                      <th className="px-4 py-2.5 text-right">Fetched / Ledger</th>
                      <th className="px-4 py-2.5 text-right">Updated</th>
                      <th className="px-4 py-2.5 text-right">Refunds / Revoked</th>
                      <th className="px-4 py-2.5 text-left">Notes</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-gray-700/70">
                    {loadingSync ? (
                      <tr>
                        <td colSpan={7} className="px-4 py-6 text-center text-gray-400">
                          Loading sync history...
                        </td>
                      </tr>
                    ) : reconcileData.runs.length === 0 ? (
                      <tr>
                        <td colSpan={7} className="px-4 py-6 text-center text-gray-400">
                          No reconciliation runs recorded yet.
                        </td>
                      </tr>
                    ) : (
                      reconcileData.runs.map((run) => {
                        const runBadge = RUN_STATUS_BADGES[run.status] || {
                          label: formatHumanLabel(run.status),
                          cls: RUN_STATUS_BADGES.skipped_unconfigured.cls,
                        };
                        return (
                          <tr key={run.id}>
                            <td className="px-4 py-2.5 text-gray-300">
                              <TimeDisplay value={run.started_at} />
                            </td>
                            <td className="px-4 py-2.5 capitalize text-gray-300">
                              {formatHumanLabel(run.trigger)}
                            </td>
                            <td className="px-4 py-2.5">
                              <span
                                className={`rounded-full border px-2 py-0.5 font-semibold ${runBadge.cls}`}
                              >
                                {runBadge.label}
                              </span>
                            </td>
                            <td className="px-4 py-2.5 text-right font-mono text-gray-200">
                              {run.provider_count} / {run.ledger_count}
                            </td>
                            <td className="px-4 py-2.5 text-right font-mono text-gray-200">{run.drift_count}</td>
                            <td className="px-4 py-2.5 text-right font-mono text-gray-200">
                              {run.refunds_processed} / {run.roles_revoked}
                            </td>
                            <td className="px-4 py-2.5 text-gray-400 max-w-xs truncate" title={run.error_message || ''}>
                              {run.error_message || '—'}
                            </td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
            </section>

            {/* Recorded Donations Ledger (Masked) */}
            <section className="bg-gray-800 border border-gray-700 rounded-xl overflow-hidden">
              <div className="px-5 py-4 border-b border-gray-700">
                <h3 className="text-base font-semibold text-white">Recorded Givebutter Ledger (Privacy-Masked)</h3>
                <p className="text-xs text-gray-400">
                  Every donor email is stored strictly as an HMAC-SHA256 hash plus the masked preview shown below.
                </p>
              </div>
              <div className="overflow-x-auto">
                <table className="min-w-full divide-y divide-gray-700 text-xs">
                  <thead className="bg-gray-900/70 uppercase text-gray-400">
                    <tr>
                      <th className="px-4 py-2.5 text-left">Transaction ID</th>
                      <th className="px-4 py-2.5 text-left">Masked Email</th>
                      <th className="px-4 py-2.5 text-right">Amount</th>
                      <th className="px-4 py-2.5 text-left">Status</th>
                      <th className="px-4 py-2.5 text-left">Source</th>
                      <th className="px-4 py-2.5 text-left">Donated</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-gray-700/70">
                    {reconcileData.records.length === 0 ? (
                      <tr>
                        <td colSpan={6} className="px-4 py-6 text-center text-gray-400">
                          No Givebutter transactions recorded yet.
                        </td>
                      </tr>
                    ) : (
                      reconcileData.records.map((rec) => (
                        <tr key={rec.id}>
                          <td className="px-4 py-2.5 font-mono text-gray-200">
                            {rec.external_transaction_id}
                            {rec.is_recurring && (
                              <span className="ml-2 rounded bg-indigo-500/20 text-indigo-300 px-1.5 py-0.5 text-[10px]">
                                Recurring
                              </span>
                            )}
                          </td>
                          <td className="px-4 py-2.5 font-mono text-gray-300">
                            {rec.masked_email || <span className="text-gray-500">Anonymous</span>}
                          </td>
                          <td className="px-4 py-2.5 text-right font-mono text-white">
                            {formatCurrency(rec.amount_cents, rec.currency)}
                            {rec.refunded_cents > 0 && (
                              <span className="block text-[11px] text-rose-300">
                                -{formatCurrency(rec.refunded_cents, rec.currency)} refunded
                              </span>
                            )}
                          </td>
                          <td className="px-4 py-2.5 capitalize text-gray-200">
                            {formatHumanLabel(rec.status)}
                          </td>
                          <td className="px-4 py-2.5 capitalize text-gray-400">
                            {formatHumanLabel(rec.source)}
                          </td>
                          <td className="px-4 py-2.5 text-gray-300">
                            <TimeDisplay value={rec.donated_at} />
                          </td>
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
              {totalRecordPages > 1 && (
                <div className="flex items-center justify-between px-4 py-2.5 bg-gray-900/50 border-t border-gray-700 text-xs text-gray-400">
                  <span>
                    Page {recordsPage} of {totalRecordPages}
                  </span>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      disabled={recordsPage <= 1}
                      onClick={() => setRecordsPage((p) => Math.max(1, p - 1))}
                      className="rounded bg-gray-800 hover:bg-gray-700 disabled:opacity-40 px-2.5 py-1 text-gray-200"
                    >
                      Previous
                    </button>
                    <button
                      type="button"
                      disabled={recordsPage >= totalRecordPages}
                      onClick={() => setRecordsPage((p) => Math.min(totalRecordPages, p + 1))}
                      className="rounded bg-gray-800 hover:bg-gray-700 disabled:opacity-40 px-2.5 py-1 text-gray-200"
                    >
                      Next
                    </button>
                  </div>
                </div>
              )}
            </section>

            {/* Recent Webhook Deliveries */}
            <section className="bg-gray-800 border border-gray-700 rounded-xl overflow-hidden">
              <div className="px-5 py-4 border-b border-gray-700">
                <h3 className="text-base font-semibold text-white">Recent Givebutter Webhook Deliveries</h3>
                <p className="text-xs text-gray-400">
                  Idempotent audit log of incoming signed webhook events (zero raw PII stored).
                </p>
              </div>
              <div className="overflow-x-auto">
                <table className="min-w-full divide-y divide-gray-700 text-xs">
                  <thead className="bg-gray-900/70 uppercase text-gray-400">
                    <tr>
                      <th className="px-4 py-2.5 text-left">Received</th>
                      <th className="px-4 py-2.5 text-left">Event Type</th>
                      <th className="px-4 py-2.5 text-left">Transaction</th>
                      <th className="px-4 py-2.5 text-left">Status</th>
                      <th className="px-4 py-2.5 text-left">Detail</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-gray-700/70">
                    {webhooksData.events.length === 0 ? (
                      <tr>
                        <td colSpan={5} className="px-4 py-6 text-center text-gray-400">
                          No webhook events received yet.
                        </td>
                      </tr>
                    ) : (
                      webhooksData.events.map((ev) => {
                        const whBadge = WEBHOOK_STATUS_BADGES[ev.status] || {
                          label: formatHumanLabel(ev.status),
                          cls: WEBHOOK_STATUS_BADGES.ignored.cls,
                        };
                        const formattedDetail = formatWebhookDetail(ev.detail_json);
                        return (
                          <tr key={ev.id}>
                            <td className="px-4 py-2.5 text-gray-300">
                              <TimeDisplay value={ev.received_at} />
                            </td>
                            <td className="px-4 py-2.5 font-mono text-gray-200">{ev.event_type}</td>
                            <td className="px-4 py-2.5 font-mono text-gray-300">{ev.external_transaction_id || '—'}</td>
                            <td className="px-4 py-2.5">
                              <span
                                className={`rounded-full border px-2 py-0.5 font-semibold ${whBadge.cls}`}
                              >
                                {whBadge.label}
                              </span>
                            </td>
                            <td
                              className="px-4 py-2.5 text-gray-300 max-w-xs truncate"
                              title={formattedDetail !== '—' ? formattedDetail : undefined}
                            >
                              {formattedDetail}
                            </td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
              {totalWebhookPages > 1 && (
                <div className="flex items-center justify-between px-4 py-2.5 bg-gray-900/50 border-t border-gray-700 text-xs text-gray-400">
                  <span>
                    Page {webhooksPage} of {totalWebhookPages}
                  </span>
                  <div className="flex gap-2">
                    <button
                      type="button"
                      disabled={webhooksPage <= 1}
                      onClick={() => setWebhooksPage((p) => Math.max(1, p - 1))}
                      className="rounded bg-gray-800 hover:bg-gray-700 disabled:opacity-40 px-2.5 py-1 text-gray-200"
                    >
                      Previous
                    </button>
                    <button
                      type="button"
                      disabled={webhooksPage >= totalWebhookPages}
                      onClick={() => setWebhooksPage((p) => Math.min(totalWebhookPages, p + 1))}
                      className="rounded bg-gray-800 hover:bg-gray-700 disabled:opacity-40 px-2.5 py-1 text-gray-200"
                    >
                      Next
                    </button>
                  </div>
                </div>
              )}
            </section>
          </div>
        )}

        {/* TAB 3: Settings & Setup (also default local-only view for secondary network servers) */}
        {(ledgerRestricted || tab === 'settings') && (
          <div className="grid grid-cols-1 lg:grid-cols-5 gap-6">
            <form
              onSubmit={handleSaveSettings}
              className="lg:col-span-3 bg-gray-800 border border-gray-700 rounded-xl p-6 space-y-5"
            >
              <div>
                <h3 className="text-base font-semibold text-white">
                  {ledgerRestricted
                    ? 'Local Server Supporter Settings'
                    : 'Guild Donation & Supporter Settings'}
                </h3>
                {ledgerRestricted && (
                  <p className="text-xs text-gray-400 mt-1">
                    Verified supporters from the shared Community Network automatically sync to the
                    Discord role you pick below.
                  </p>
                )}
              </div>

              <label className="flex items-start gap-3 rounded-xl bg-gray-900/70 border border-gray-700 p-4 cursor-pointer">
                <input
                  type="checkbox"
                  checked={Boolean(settingsForm.enabled)}
                  onChange={(e) => setSettingsForm((s) => ({ ...s, enabled: e.target.checked }))}
                  className="mt-1 rounded bg-gray-900 border-gray-600 text-indigo-600"
                />
                <div>
                  <p className="text-sm font-medium text-white">
                    Enable Givebutter Supporter Perks on This Server
                  </p>
                  <p className="text-xs text-gray-400">
                    Turns Supporter role grants and revocations on or off specifically for this
                    Discord server.
                  </p>
                </div>
              </label>

              {!ledgerRestricted && (
                <div>
                  <label className="block text-xs font-semibold text-gray-300 mb-1.5" htmlFor="gb-donation-url">
                    Givebutter Campaign URL
                  </label>
                  <input
                    id="gb-donation-url"
                    type="url"
                    required
                    value={settingsForm.donation_url}
                    onChange={(e) => setSettingsForm((s) => ({ ...s, donation_url: e.target.value }))}
                    placeholder="https://givebutter.com/wlmn"
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
                  />
                  <p className="text-xs text-gray-400 mt-1">
                    Linked from the <code className="text-indigo-300">/donate</code> Discord command and the self-service claim page.
                  </p>
                </div>
              )}

              <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
                <div>
                  <label className="block text-xs font-semibold text-gray-300 mb-1.5" htmlFor="gb-supporter-role">
                    Discord Supporter Role
                  </label>
                  <select
                    id="gb-supporter-role"
                    value={settingsForm.supporter_role_id}
                    onChange={(e) => setSettingsForm((s) => ({ ...s, supporter_role_id: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
                  >
                    <option value="">Not selected</option>
                    {supporterRoleMissing && (
                      <option value={settingsForm.supporter_role_id}>
                        {botConnected
                          ? `Missing role (${settingsForm.supporter_role_id})`
                          : `Role ${settingsForm.supporter_role_id}`}
                      </option>
                    )}
                    {assignableRoles.map((r) => (
                      <option key={r.id} value={r.id}>
                        @{r.name}
                      </option>
                    ))}
                  </select>
                  <p className="text-xs text-gray-400 mt-1">
                    Make sure this role sits below the bot&apos;s highest role in Discord.
                  </p>
                </div>

                <div>
                  <label className="block text-xs font-semibold text-gray-300 mb-1.5" htmlFor="gb-alert-channel">
                    Sync & Refund Alert Channel (Optional)
                  </label>
                  <select
                    id="gb-alert-channel"
                    value={settingsForm.alert_channel_id}
                    onChange={(e) => setSettingsForm((s) => ({ ...s, alert_channel_id: e.target.value }))}
                    className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
                  >
                    <option value="">None (dashboard only)</option>
                    {alertChannelMissing && (
                      <option value={settingsForm.alert_channel_id}>
                        {botConnected
                          ? `Missing channel (${settingsForm.alert_channel_id})`
                          : `Channel ${settingsForm.alert_channel_id}`}
                      </option>
                    )}
                    {textChannels.map((c) => (
                      <option key={c.id} value={c.id}>
                        #{c.name}
                      </option>
                    ))}
                  </select>
                  <p className="text-xs text-gray-400 mt-1">
                    Posts a staff notice if Givebutter reconciliation fails or auto-revokes roles on refund.
                  </p>
                </div>
              </div>

              <div className="space-y-3 pt-2 border-t border-gray-700">
                {!ledgerRestricted && (
                  <>
                    <label className="flex items-start gap-3 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={settingsForm.self_service_claim_enabled}
                        onChange={(e) =>
                          setSettingsForm((s) => ({ ...s, self_service_claim_enabled: e.target.checked }))
                        }
                        className="mt-1 rounded bg-gray-900 border-gray-600 text-indigo-600"
                      />
                      <div>
                        <p className="text-sm font-medium text-white">Enable Self-Service Supporter Claiming</p>
                        <p className="text-xs text-gray-400">
                          Allows Discord members to sign in at <code>/donate</code> and verify their donation email with a 6-digit code.
                        </p>
                      </div>
                    </label>

                    <label className="flex items-start gap-3 cursor-pointer">
                      <input
                        type="checkbox"
                        checked={settingsForm.auto_revoke_on_refund}
                        onChange={(e) =>
                          setSettingsForm((s) => ({ ...s, auto_revoke_on_refund: e.target.checked }))
                        }
                        className="mt-1 rounded bg-gray-900 border-gray-600 text-indigo-600"
                      />
                      <div>
                        <p className="text-sm font-medium text-white">Auto-Revoke Supporter Role on Full Refund / Chargeback</p>
                        <p className="text-xs text-gray-400">
                          Automatically revokes links and removes the Supporter role when Givebutter reports a full refund
                          and the donor has no other active qualifying donations.
                        </p>
                      </div>
                    </label>
                  </>
                )}

                <label className="flex items-start gap-3 cursor-pointer">
                  <input
                    type="checkbox"
                    checked={settingsForm.send_confirmation_dm}
                    onChange={(e) =>
                      setSettingsForm((s) => ({ ...s, send_confirmation_dm: e.target.checked }))
                    }
                    className="mt-1 rounded bg-gray-900 border-gray-600 text-indigo-600"
                  />
                  <div>
                    <p className="text-sm font-medium text-white">Send Best-Effort Discord Confirmation DMs</p>
                    <p className="text-xs text-gray-400">
                      Sends a thank-you DM when a member&apos;s Supporter role is activated (and a polite update if auto-revoked on refund).
                    </p>
                  </div>
                </label>
              </div>

              {!ledgerRestricted && (
                <div className="grid grid-cols-1 sm:grid-cols-2 gap-4 pt-2 border-t border-gray-700">
                  <div>
                    <label className="block text-xs font-semibold text-gray-300 mb-1.5" htmlFor="gb-code-ttl">
                      Verification Code TTL (Minutes, 5–60)
                    </label>
                    <input
                      id="gb-code-ttl"
                      type="number"
                      required
                      step="1"
                      min={5}
                      max={60}
                      value={settingsForm.code_ttl_minutes}
                      onChange={(e) => setSettingsForm((s) => ({ ...s, code_ttl_minutes: e.target.value }))}
                      className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
                    />
                  </div>
                  <div>
                    <label className="block text-xs font-semibold text-gray-300 mb-1.5" htmlFor="gb-max-attempts">
                      Max Verification Attempts (1–10)
                    </label>
                    <input
                      id="gb-max-attempts"
                      type="number"
                      required
                      step="1"
                      min={1}
                      max={10}
                      value={settingsForm.max_verify_attempts}
                      onChange={(e) => setSettingsForm((s) => ({ ...s, max_verify_attempts: e.target.value }))}
                      className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
                    />
                  </div>
                </div>
              )}

              <div className="pt-2">
                <button
                  type="submit"
                  disabled={savingSettings || loadingOverview}
                  className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-60 px-5 py-2.5 text-sm font-semibold text-white transition"
                >
                  {savingSettings
                    ? 'Saving...'
                    : ledgerRestricted
                      ? 'Save Local Supporter Settings'
                      : 'Save Donation Settings'}
                </button>
              </div>
            </form>

            {/* Right column: Connection health & Webhook setup (Primary) OR Local Status & Inherited Policy (Secondary) */}
            {ledgerRestricted ? (
              <div className="lg:col-span-2 space-y-4">
                <div className="bg-gray-800 border border-gray-700 rounded-xl p-5 space-y-3">
                  <h3 className="text-sm font-semibold text-white flex items-center gap-2">
                    <HeartIcon className="h-4 w-4 text-amber-400" />
                    Local Server Readiness
                  </h3>
                  <div className="space-y-2 text-xs">
                    <div className="flex items-center justify-between">
                      <span className="text-gray-300">Server Perks Status</span>
                      <StatusPill
                        ok={Boolean(settingsForm.enabled)}
                        okLabel="Enabled"
                        warnLabel="Paused"
                      />
                    </div>
                    <div className="flex items-center justify-between">
                      <span className="text-gray-300">Local Supporter Role</span>
                      <StatusPill
                        ok={Boolean(settingsForm.supporter_role_id)}
                        okLabel="Configured"
                        warnLabel="Select Role"
                      />
                    </div>
                    <div className="flex items-center justify-between">
                      <span className="text-gray-300">Confirmation DMs</span>
                      <StatusPill
                        ok={Boolean(settingsForm.send_confirmation_dm)}
                        okLabel="On"
                        warnLabel="Off"
                      />
                    </div>
                  </div>
                </div>

                <div className="bg-gray-800 border border-gray-700 rounded-xl p-5 space-y-3 text-xs">
                  <h3 className="text-sm font-semibold text-white">
                    Inherited Network Policy (Primary Server)
                  </h3>
                  <p className="text-gray-400">
                    These shared campaign and claim rules are configured on the Primary Server and
                    apply across all participating Community Network servers.
                  </p>
                  <dl className="space-y-2 pt-1">
                    <div className="flex items-center justify-between gap-2">
                      <dt className="text-gray-400">Campaign URL</dt>
                      <dd className="text-indigo-300 truncate max-w-[200px]">
                        {safeCampaignUrl ? (
                          <a
                            href={safeCampaignUrl}
                            target="_blank"
                            rel="noopener noreferrer"
                            className="hover:underline"
                          >
                            {settingsForm.donation_url}
                          </a>
                        ) : (
                          settingsForm.donation_url || '—'
                        )}
                      </dd>
                    </div>
                    <div className="flex items-center justify-between gap-2">
                      <dt className="text-gray-400">Self-Service Claiming</dt>
                      <dd className="font-medium text-gray-200">
                        {settingsForm.self_service_claim_enabled ? 'Enabled' : 'Paused'}
                      </dd>
                    </div>
                    <div className="flex items-center justify-between gap-2">
                      <dt className="text-gray-400">Auto-Revoke on Refund</dt>
                      <dd className="font-medium text-gray-200">
                        {settingsForm.auto_revoke_on_refund ? 'Enabled' : 'Manual only'}
                      </dd>
                    </div>
                    <div className="flex items-center justify-between gap-2">
                      <dt className="text-gray-400">Verification Code TTL</dt>
                      <dd className="font-medium text-gray-200">
                        {settingsForm.code_ttl_minutes} min (max {settingsForm.max_verify_attempts}{' '}
                        attempts)
                      </dd>
                    </div>
                  </dl>
                </div>
              </div>
            ) : (
              <div className="lg:col-span-2 space-y-4">
                <div className="bg-gray-800 border border-gray-700 rounded-xl p-5 space-y-3">
                  <h3 className="text-sm font-semibold text-white flex items-center gap-2">
                    <HeartIcon className="h-4 w-4 text-amber-400" />
                    Integration Health
                  </h3>
                  <div className="space-y-2 text-xs">
                    <div className="flex items-center justify-between">
                      <span className="text-gray-300">HMAC Hash Secret</span>
                      <StatusPill
                        ok={Boolean(overview?.hash_secret_configured)}
                        okLabel="Configured"
                        warnLabel="Required (32+ chars)"
                      />
                    </div>
                    <div className="flex items-center justify-between">
                      <span className="text-gray-300">Givebutter API Key</span>
                      <StatusPill
                        ok={Boolean(overview?.givebutter_api_configured)}
                        okLabel="Configured"
                        warnLabel="Not Set"
                      />
                    </div>
                    <div className="flex items-center justify-between">
                      <span className="text-gray-300">Webhook Signing Secret</span>
                      <StatusPill
                        ok={Boolean(overview?.webhook_secret_configured)}
                        okLabel="Configured"
                        warnLabel="Not Set"
                      />
                    </div>
                    <div className="flex items-center justify-between">
                      <span className="text-gray-300">Verification Email</span>
                      <StatusPill
                        ok={overview?.email_provider && overview.email_provider !== 'unconfigured'}
                        okLabel={overview?.email_provider === 'resend' ? 'Resend API' : 'Webhook'}
                        warnLabel="Not Set"
                      />
                    </div>
                    <div className="flex items-center justify-between">
                      <span className="text-gray-300">Supporter Role</span>
                      <StatusPill
                        ok={Boolean(overview?.supporter_role_id)}
                        okLabel="Configured"
                        warnLabel="Select Role"
                      />
                    </div>
                  </div>
                </div>

                <div className="bg-gray-800 border border-gray-700 rounded-xl p-5 space-y-3 text-xs">
                  <h3 className="text-sm font-semibold text-white">Givebutter Webhook Setup</h3>
                  <p className="text-gray-400">
                    In Givebutter (<strong>Settings → Developers → Webhooks</strong>), add this endpoint URL and subscribe
                    to <code className="text-amber-200">transaction.succeeded</code> and{' '}
                    <code className="text-amber-200">refund.created</code>:
                  </p>
                  <div className="flex items-center gap-2 bg-gray-900 border border-gray-700 rounded-lg px-3 py-2">
                    <code className="text-indigo-300 break-all flex-1">
                      {overview?.webhook_endpoint_url || 'https://bot.wlmn.org/api/webhooks/givebutter'}
                    </code>
                    <button
                      type="button"
                      onClick={() =>
                        copyText(
                          overview?.webhook_endpoint_url || 'https://bot.wlmn.org/api/webhooks/givebutter',
                          'webhook URL'
                        )
                      }
                      className="text-gray-400 hover:text-white p-1"
                      title="Copy webhook URL"
                      aria-label="Copy webhook URL"
                    >
                      <ClipboardDocumentIcon className="h-4 w-4" />
                    </button>
                  </div>
                  <p className="text-gray-400 pt-1">
                    Required server <code className="text-gray-200">.env</code> variables:
                  </p>
                  <ul className="space-y-1 font-mono text-[11px] text-gray-300 bg-gray-900/80 border border-gray-700 rounded-lg p-3">
                    <li>GIVEBUTTER_API_KEY</li>
                    <li>GIVEBUTTER_WEBHOOK_SECRET</li>
                    <li>DONATION_CLAIM_HASH_SECRET</li>
                    <li>RESEND_API_KEY</li>
                    <li>DONATION_EMAIL_FROM</li>
                  </ul>
                </div>
              </div>
            )}
          </div>
        )}
      </div>

      {/* Create Manual Donor Link Modal */}
      {createOpen && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-4"
          role="dialog"
          aria-modal="true"
          aria-label="Create Donor Link"
        >
          <div
            className="fixed inset-0 bg-black/70 backdrop-blur-xs"
            onClick={() => !creatingLink && setCreateOpen(false)}
            aria-hidden="true"
          />
          <form
            onSubmit={handleCreateLink}
            className="relative z-10 w-full max-w-lg rounded-2xl bg-gray-800 border border-gray-700 shadow-2xl p-6 space-y-4"
          >
            <div className="flex items-center justify-between">
              <h3 className="text-lg font-bold text-white">Link Donor to Discord Member</h3>
              <button
                type="button"
                disabled={creatingLink}
                onClick={() => !creatingLink && setCreateOpen(false)}
                className="text-gray-400 hover:text-white p-1 disabled:opacity-40"
                aria-label="Close modal"
              >
                <XMarkIcon className="h-5 w-5" />
              </button>
            </div>
            <p className="text-xs text-gray-400">
              The donor email is immediately normalized, HMAC-SHA256 hashed, and masked — plaintext is never persisted.
            </p>

            <div>
              <label className="block text-xs font-semibold text-gray-300 mb-1">
                Search Discord Member (or paste User ID below)
              </label>
              <input
                type="text"
                value={memberQuery}
                onChange={(e) => setMemberQuery(e.target.value)}
                placeholder="Type a display name or @username..."
                className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
              />
              {memberMatches.length > 0 && (
                <div className="mt-1.5 max-h-36 overflow-y-auto rounded-lg bg-gray-900 border border-gray-700 divide-y divide-gray-800">
                  {memberMatches.map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      onClick={() => {
                        skipNextMemberSearchRef.current = true;
                        setCreateMemberId(String(m.id || ''));
                        setMemberQuery(`${m.display_name} (@${m.username})`);
                        setMemberMatches([]);
                      }}
                      className="w-full px-3 py-2 text-left text-xs hover:bg-gray-800 flex items-center justify-between"
                    >
                      <span className="text-white font-medium">{m.display_name}</span>
                      <span className="font-mono text-gray-400">{m.id}</span>
                    </button>
                  ))}
                </div>
              )}
            </div>

            <div>
              <label className="block text-xs font-semibold text-gray-300 mb-1" htmlFor="create-donor-member-id">
                Discord User ID
              </label>
              <input
                id="create-donor-member-id"
                type="text"
                required
                value={createMemberId}
                onChange={(e) => setCreateMemberId(e.target.value)}
                placeholder="123456789012345678"
                className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm font-mono text-white"
              />
            </div>

            <div>
              <label className="block text-xs font-semibold text-gray-300 mb-1" htmlFor="create-donor-email">
                Givebutter Donor Email
              </label>
              <input
                id="create-donor-email"
                type="email"
                required
                value={createEmail}
                onChange={(e) => setCreateEmail(e.target.value)}
                placeholder="donor@example.com"
                className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-sm text-white"
              />
            </div>

            <label className="flex items-start gap-2.5 cursor-pointer pt-1">
              <input
                type="checkbox"
                checked={createAutoVerify}
                onChange={(e) => setCreateAutoVerify(e.target.checked)}
                className="mt-0.5 rounded bg-gray-900 border-gray-600 text-indigo-600"
              />
              <span className="text-xs text-gray-300">
                Verify immediately and apply the Discord Supporter role now
              </span>
            </label>

            <div className="flex justify-end gap-2 pt-2">
              <button
                type="button"
                disabled={creatingLink}
                onClick={() => setCreateOpen(false)}
                className="rounded-lg bg-gray-700 hover:bg-gray-600 px-4 py-2 text-xs font-semibold text-gray-100"
              >
                Cancel
              </button>
              <button
                type="submit"
                disabled={creatingLink}
                className="rounded-lg bg-indigo-600 hover:bg-indigo-500 disabled:opacity-60 px-4 py-2 text-xs font-semibold text-white"
              >
                {creatingLink ? 'Saving...' : createAutoVerify ? 'Link & Verify' : 'Create Pending Link'}
              </button>
            </div>
          </form>
        </div>
      )}

      {/* Confirm Verify Pending Link */}
      <ConfirmDialog
        open={Boolean(verifyTarget)}
        variant="success"
        title="Verify donor link & grant Supporter role?"
        description={
          verifyTarget
            ? `Verify link #${verifyTarget.id} (${verifyTarget.masked_email}) for ${verifyTarget.member_name} and immediately apply the Discord Supporter role.`
            : ''
        }
        confirmLabel="Verify & Grant Role"
        busy={mutatingLink}
        onConfirm={handleConfirmVerify}
        onCancel={() => setVerifyTarget(null)}
      />

      {/* Confirm Revoke Donor Link */}
      <ConfirmDialog
        open={Boolean(revokeTarget)}
        variant="danger"
        title="Revoke this donor link?"
        description={
          revokeTarget
            ? `Revoke link #${revokeTarget.id} (${revokeTarget.masked_email}) for ${revokeTarget.member_name}. If they have no other verified links, their Discord Supporter role will be removed automatically.`
            : ''
        }
        confirmLabel="Revoke Link"
        busy={mutatingLink}
        onConfirm={handleConfirmRevoke}
        onCancel={() => setRevokeTarget(null)}
      >
        <div className="mt-3">
          <label className="block text-xs font-semibold text-gray-300 mb-1" htmlFor="revoke-donor-reason">
            Reason (optional, saved to audit trail)
          </label>
          <input
            id="revoke-donor-reason"
            type="text"
            maxLength={300}
            value={revokeReason}
            onChange={(e) => setRevokeReason(e.target.value)}
            placeholder="e.g. Refunded donation or linked to wrong Discord account"
            className="w-full rounded-lg bg-gray-900 border border-gray-600 px-3 py-2 text-xs text-white"
          />
        </div>
      </ConfirmDialog>
    </PageGuideLayout>
  );
}
