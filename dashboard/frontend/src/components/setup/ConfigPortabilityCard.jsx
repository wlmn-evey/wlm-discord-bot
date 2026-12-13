import React, { useId, useRef, useState } from 'react';
import {
  ArrowDownTrayIcon,
  ArrowUpTrayIcon,
  CheckCircleIcon,
  ChevronDownIcon,
  ChevronUpIcon,
  DocumentArrowUpIcon,
  DocumentMagnifyingGlassIcon,
  ExclamationTriangleIcon,
  XMarkIcon,
} from '@heroicons/react/24/outline';
import {
  applyGuildConfigImport,
  exportGuildConfig,
  previewGuildConfigImport,
} from '../../api';
import { useToast } from '../../context/ToastContext';
import ConfirmDialog from '../ConfirmDialog';
import { formatNumber } from '../../utils/format';

const SECTION_LABELS = {
  guild_settings: 'Core Server Settings',
  xp: 'XP & Level Rewards',
  'xp.settings': 'XP Settings',
  'xp.level_rewards': 'XP Level Rewards',
  'xp.role_multipliers': 'XP Role Multipliers',
  qa: 'Community Q&A',
  suggestions: 'Suggestion Box',
  ask_mod: 'Ask a Mod',
  automod: 'Automod & Escalation',
  'automod.rules': 'Automod Rules',
  'automod.escalation_tiers': 'Escalation Tiers',
  safety_flags: 'Safety Flag Controls',
  goose: 'Goose Events',
  public_leaderboard: 'Public Leaderboards',
  checkins: 'Welcome Check-Ins',
  birthdays: 'Announcements & Birthdays',
  self_roles: 'Self-Assignable Roles',
  census: 'Onboarding Census',
  'census.settings': 'Census Settings',
  'census.categories': 'Census Categories',
};

function formatSectionLabel(key) {
  return SECTION_LABELS[key] || key;
}

function formatJsonPreviewValue(value) {
  if (value === null || value === undefined) return 'Not set';
  if (typeof value === 'boolean') return value ? 'Enabled' : 'Disabled';
  if (typeof value === 'number') return String(value);
  if (typeof value === 'string') return value === '' ? '(empty)' : value;
  if (Array.isArray(value)) {
    if (value.length === 0) return '[]';
    const joined = value
      .slice(0, 4)
      .map((item) => (typeof item === 'object' ? JSON.stringify(item) : String(item)))
      .join(', ');
    return value.length > 4 ? `[${joined}, +${value.length - 4} more]` : `[${joined}]`;
  }
  const encoded = JSON.stringify(value);
  return encoded.length > 120 ? `${encoded.slice(0, 117)}...` : encoded;
}

function ConfigPortabilityCard({
  guildId = null,
  guildName = null,
  rehearsalMode = false,
  defaultImportOpen = false,
  onImported = null,
}) {
  const toast = useToast();
  const fileInputId = useId();
  const textareaId = useId();
  const policyId = useId();
  const fileInputRef = useRef(null);

  const [exporting, setExporting] = useState(false);
  const [importOpen, setImportOpen] = useState(Boolean(defaultImportOpen));
  const [rawJson, setRawJson] = useState('');
  const [fileName, setFileName] = useState(null);
  const [missingRefPolicy, setMissingRefPolicy] = useState('skip_missing');
  const [parseError, setParseError] = useState(null);

  const [previewing, setPreviewing] = useState(false);
  const [review, setReview] = useState(null);
  const preview = review?.result;
  const draftRevision = useRef(0);
  const invalidatePreview = () => {
    draftRevision.current += 1;
    setReview(null);
    setConfirmOpen(false);
  };
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [applying, setApplying] = useState(false);
  const [applyResult, setApplyResult] = useState(null);

  const exportInFlightRef = useRef(false);
  const previewInFlightRef = useRef(false);
  const applyInFlightRef = useRef(false);

  const parseDraftConfig = () => {
    const trimmed = rawJson.trim();
    if (!trimmed) {
      setParseError('Paste a portable guild config JSON document or upload a .json file first.');
      return null;
    }
    try {
      const parsed = JSON.parse(trimmed);
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
        setParseError('Imported JSON must be an object with format "wlm-guild-config-v1".');
        return null;
      }
      setParseError(null);
      return parsed;
    } catch {
      setParseError('This JSON could not be parsed. Check for missing commas, quotes, or braces.');
      return null;
    }
  };

  const handleExport = async () => {
    if (exportInFlightRef.current) return;
    exportInFlightRef.current = true;
    try {
      setExporting(true);
      const filename = await exportGuildConfig(guildId);
      toast.success(`Exported sanitized server configuration (${filename}).`);
    } catch (err) {
      toast.error(err?.message || 'Could not export server configuration.');
    } finally {
      exportInFlightRef.current = false;
      setExporting(false);
    }
  };

  const handleFileSelected = async (event) => {
    const file = event.target.files?.[0];
    if (!file) return;
    invalidatePreview();
    const revision = draftRevision.current;
    try {
      const text = await file.text();
      if (revision !== draftRevision.current) return;
      setRawJson(text);
      setFileName(file.name);
      setParseError(null);
      invalidatePreview();
      setApplyResult(null);
      setImportOpen(true);
    } catch {
      if (revision === draftRevision.current) setParseError('Could not read the selected file. Try pasting the JSON directly.');
    } finally {
      if (fileInputRef.current) {
        fileInputRef.current.value = '';
      }
    }
  };

  const handlePreview = async () => {
    if (previewInFlightRef.current) return;
    const parsed = parseDraftConfig();
    if (!parsed) return;

    const revision = draftRevision.current;
    const payload = {
      config: parsed.config && typeof parsed.config === 'object' ? parsed.config : parsed,
      missing_ref_policy: missingRefPolicy,
    };
    previewInFlightRef.current = true;
    try {
      setPreviewing(true);
      setApplyResult(null);
      const res = await previewGuildConfigImport(payload, guildId);
      if (revision !== draftRevision.current) return;
      setReview({ result: res, payload, guildId, revision });
      setParseError(null);
    } catch (err) {
      if (revision !== draftRevision.current) return;
      setReview(null);
      setParseError(err?.message || 'Could not validate this configuration file.');
      toast.error(err?.message || 'Could not preview configuration import.');
    } finally {
      previewInFlightRef.current = false;
      setPreviewing(false);
    }
  };

  const handleApplyConfirmed = async () => {
    if (applyInFlightRef.current) return;
    if (!review?.result.can_apply || review.guildId !== guildId || review.revision !== draftRevision.current) {
      setConfirmOpen(false);
      return;
    }

    applyInFlightRef.current = true;
    try {
      setApplying(true);
      const res = await applyGuildConfigImport(review.payload, review.guildId);
      setApplyResult(res);
      setConfirmOpen(false);
      invalidatePreview();
      toast.success(
        `Imported ${formatNumber(res.sections_applied?.length || 0)} configuration section(s) with ${formatNumber(res.changes_applied || 0)} change(s).`
      );
      await onImported?.(res);
    } catch (err) {
      setConfirmOpen(false);
      toast.error(err?.message || 'Could not apply imported configuration.');
    } finally {
      applyInFlightRef.current = false;
      setApplying(false);
    }
  };

  const handleClearImport = () => {
    setRawJson('');
    setFileName(null);
    setParseError(null);
    invalidatePreview();
    setApplyResult(null);
  };

  const missingRefs = preview?.missing_discord_refs || [];
  const changes = preview?.changes || [];
  const warnings = preview?.warnings || [];

  return (
    <section
      aria-label="Portable server configuration export and import"
      className="wlm-ledger rounded-xl overflow-hidden divide-y divide-line bg-card"
    >
      <div className="px-5 py-4 flex flex-col sm:flex-row sm:items-center justify-between gap-3 bg-card">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="font-display text-base font-bold text-ink">
              Portable Server Configuration (JSON)
            </h2>
            {rehearsalMode && (
              <span className="inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold bg-accent-soft text-accent-ink border border-accent-border">
                Rehearsal Safe
              </span>
            )}
          </div>
          <p className="text-xs text-ink-secondary mt-1 max-w-2xl leading-relaxed">
            Export a sanitized JSON snapshot of this server&apos;s settings (no secrets, sessions,
            webhooks, or member data), or run a dry-run diff preview before importing into{' '}
            {guildName || 'this server'}.
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-2 shrink-0">
          <button
            type="button"
            disabled={exporting}
            onClick={handleExport}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-50"
          >
            <ArrowDownTrayIcon className="h-4 w-4" aria-hidden="true" />
            {exporting ? 'Exporting JSON...' : 'Export Config JSON'}
          </button>
          <button
            type="button"
            aria-expanded={importOpen}
            onClick={() => setImportOpen((prev) => !prev)}
            className="wlm-pressable inline-flex items-center gap-1.5 px-3.5 py-2 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
          >
            <ArrowUpTrayIcon className="h-4 w-4" aria-hidden="true" />
            <span>Import Config JSON</span>
            {importOpen ? (
              <ChevronUpIcon className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
            ) : (
              <ChevronDownIcon className="h-3.5 w-3.5 text-ink-muted" aria-hidden="true" />
            )}
          </button>
        </div>
      </div>

      {applyResult && (
        <div
          role="status"
          className="px-5 py-3.5 bg-sage-bg/70 text-xs text-sage-ink flex flex-wrap items-center justify-between gap-2"
        >
          <div className="flex items-start gap-2">
            <CheckCircleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
            <div className="space-y-0.5">
              <p className="font-semibold">
                Imported {formatNumber(applyResult.sections_applied?.length || 0)} section(s) with{' '}
                {formatNumber(applyResult.changes_applied || 0)} setting change(s).
              </p>
              {(applyResult.skipped_discord_refs || []).length > 0 && (
                <p className="text-ink-secondary">
                  Skipped {formatNumber(applyResult.skipped_discord_refs.length)} missing Discord
                  channel or role reference(s). No Discord channels or roles were modified.
                </p>
              )}
            </div>
          </div>
          <button
            type="button"
            onClick={() => setApplyResult(null)}
            className="p-1 rounded text-sage-ink hover:text-ink"
            aria-label="Dismiss import result"
          >
            <XMarkIcon className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>
      )}

      {importOpen && (
        <div className="p-5 space-y-4 bg-inset/20">
          <div className="flex flex-col md:flex-row md:items-end justify-between gap-3">
            <div className="flex flex-wrap items-center gap-2">
              <input
                ref={fileInputRef}
                id={fileInputId}
                type="file"
                accept=".json,application/json"
                onChange={handleFileSelected}
                className="sr-only"
              />
              <label
                htmlFor={fileInputId}
                className="wlm-pressable cursor-pointer inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-semibold bg-card hover:bg-hover text-ink border border-line"
              >
                <DocumentArrowUpIcon className="h-4 w-4 text-accent-ink" aria-hidden="true" />
                Upload .json File
              </label>
              {fileName && (
                <span className="font-mono text-[11px] text-ink-secondary">
                  Loaded: {fileName}
                </span>
              )}
              {rawJson.trim() && (
                <button
                  type="button"
                  onClick={handleClearImport}
                  className="text-xs font-semibold text-ink-muted hover:text-ink underline"
                >
                  Clear
                </button>
              )}
            </div>

            <div className="space-y-1 min-w-[240px]">
              <label
                htmlFor={policyId}
                className="block text-[11px] font-semibold uppercase tracking-[0.06em] text-ink-muted"
              >
                Missing Discord IDs Policy
              </label>
              <select
                id={policyId}
                value={missingRefPolicy}
                onChange={(e) => {
                  setMissingRefPolicy(e.target.value);
                  invalidatePreview();
                }}
                className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-1.5 text-xs text-ink"
              >
                <option value="skip_missing">
                  Skip missing channels &amp; roles (Recommended)
                </option>
                <option value="reject">Reject import if any Discord ID is missing</option>
              </select>
            </div>
          </div>

          <div className="space-y-1.5">
            <label htmlFor={textareaId} className="block text-xs font-semibold text-ink">
              Portable Configuration JSON (`wlm-guild-config-v1`)
            </label>
            <textarea
              id={textareaId}
              rows={6}
              value={rawJson}
              onChange={(e) => {
                setRawJson(e.target.value);
                setParseError(null);
                invalidatePreview();
              }}
              placeholder='{"format": "wlm-guild-config-v1", "guild_settings": { ... }}'
              className="w-full rounded-lg bg-canvas border border-line-strong px-3 py-2 font-mono text-xs text-ink placeholder:text-ink-muted"
            />
          </div>

          {parseError && (
            <div
              role="alert"
              className="rounded-lg bg-clay-bg border border-clay-border px-3.5 py-2.5 text-xs text-clay-ink flex items-start gap-2"
            >
              <ExclamationTriangleIcon className="h-4 w-4 shrink-0 mt-0.5" aria-hidden="true" />
              <span>{parseError}</span>
            </div>
          )}

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={previewing || !rawJson.trim()}
              onClick={handlePreview}
              className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-2 rounded-lg text-xs font-semibold bg-accent hover:bg-accent-hover text-on-accent disabled:opacity-45"
            >
              <DocumentMagnifyingGlassIcon className="h-4 w-4" aria-hidden="true" />
              {previewing ? 'Validating & Checking Discord...' : 'Preview Diff (Dry Run)'}
            </button>
            <span className="text-[11px] text-ink-muted">
              Dry run validates bounds and live channel or role IDs with zero database writes.
            </span>
          </div>

          {preview && (
            <div className="rounded-xl border border-line bg-card overflow-hidden divide-y divide-line">
              <div className="px-4 py-3 bg-inset/35 flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <span
                    className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-md font-mono text-[11px] font-semibold border ${
                      !preview.can_apply
                        ? 'bg-clay-bg text-clay-ink border-clay-border'
                        : changes.length === 0
                          ? 'bg-inset text-ink-secondary border-line'
                          : 'bg-sage-bg text-sage-ink border-sage-border'
                    }`}
                  >
                    {!preview.can_apply ? (
                      <>
                        <ExclamationTriangleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Blocked
                      </>
                    ) : changes.length === 0 ? (
                      <>
                        <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        No Changes
                      </>
                    ) : (
                      <>
                        <CheckCircleIcon className="h-3.5 w-3.5" aria-hidden="true" />
                        Ready to Import
                      </>
                    )}
                  </span>
                  <h3 className="font-display text-sm font-bold text-ink">
                    Dry-Run Import Preview
                    {preview.source_guild_name ? ` (from ${preview.source_guild_name})` : ''}
                  </h3>
                </div>
                <button
                  type="button"
                  onClick={() => invalidatePreview()}
                  className="text-xs font-semibold text-ink-muted hover:text-ink"
                >
                  Dismiss
                </button>
              </div>

              <div className="grid grid-cols-3 divide-x divide-line text-xs bg-inset/15">
                <div className="px-4 py-2.5">
                  <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
                    Sections
                  </span>
                  <span className="font-mono text-base font-bold text-ink tabular-nums">
                    {formatNumber(preview.sections_included?.length || 0)}
                  </span>
                </div>
                <div className="px-4 py-2.5">
                  <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
                    ~ Setting Changes
                  </span>
                  <span className="font-mono text-base font-bold text-ink tabular-nums">
                    {formatNumber(changes.length)}
                  </span>
                </div>
                <div className="px-4 py-2.5">
                  <span className="font-mono text-[11px] uppercase tracking-[0.06em] text-ink-muted block">
                    ! Missing Discord Refs
                  </span>
                  <span
                    className={`font-mono text-base font-bold tabular-nums ${
                      missingRefs.length > 0 ? 'text-ochre-ink' : 'text-sage-ink'
                    }`}
                  >
                    {formatNumber(missingRefs.length)}
                  </span>
                </div>
              </div>

              {warnings.length > 0 && (
                <div className="px-4 py-3 bg-ochre-bg/70 text-xs text-ochre-ink space-y-1">
                  <p className="font-semibold flex items-center gap-1.5">
                    <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                    Review Notices
                  </p>
                  <ul className="list-disc list-inside space-y-0.5 text-ink-secondary">
                    {warnings.map((w) => (
                      <li key={w}>{w}</li>
                    ))}
                  </ul>
                </div>
              )}

              {missingRefs.length > 0 && (
                <div className="px-4 py-3 space-y-2">
                  <p className="text-xs font-semibold text-ochre-ink flex items-center gap-1.5">
                    <ExclamationTriangleIcon className="h-4 w-4 shrink-0" aria-hidden="true" />
                    Missing or Incompatible Discord References ({formatNumber(missingRefs.length)})
                  </p>
                  <div className="divide-y divide-line border border-line rounded-lg overflow-hidden bg-canvas">
                    {missingRefs.map((ref, idx) => (
                      <div
                        key={`${ref.section}-${ref.field}-${ref.id}-${idx}`}
                        className="px-3 py-2 text-xs flex flex-col sm:flex-row sm:items-center justify-between gap-1"
                      >
                        <div className="min-w-0">
                          <span className="font-semibold text-ink">
                            {formatSectionLabel(ref.section)}
                          </span>{' '}
                          <span className="font-mono text-[11px] text-ink-muted">
                            .{ref.field}
                          </span>
                          <span className="ml-2 px-1.5 py-0.5 rounded bg-ochre-bg text-ochre-ink border border-ochre-border font-mono text-[10px] uppercase">
                            {ref.kind}
                          </span>
                        </div>
                        <div className="text-[11px] text-ink-secondary font-mono">
                          {ref.id}
                          {ref.expected_name ? ` (was ${ref.expected_name})` : ''} : {ref.reason}
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              <div className="px-4 py-3 space-y-2">
                <p className="text-xs font-semibold text-ink">
                  Planned Changes ({formatNumber(changes.length)})
                </p>
                {changes.length === 0 ? (
                  <p className="text-xs text-ink-muted">
                    This configuration already matches the current server settings.
                  </p>
                ) : (
                  <div className="max-h-72 overflow-y-auto divide-y divide-line border border-line rounded-lg bg-canvas">
                    {changes.slice(0, 60).map((ch, idx) => (
                      <div
                        key={`${ch.section}-${ch.field}-${idx}`}
                        className="px-3 py-2 text-xs space-y-0.5"
                      >
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="font-semibold text-ink">
                            {formatSectionLabel(ch.section)}
                          </span>
                          <span className="font-mono text-[11px] text-accent-ink">{ch.field}</span>
                        </div>
                        <div className="font-mono text-[11px] text-ink-secondary break-all">
                          <span className="text-ink-muted">Before:</span>{' '}
                          {formatJsonPreviewValue(ch.before)}{' '}
                          <span className="text-ink-muted">→ After:</span>{' '}
                          <span className="text-ink">{formatJsonPreviewValue(ch.after)}</span>
                        </div>
                      </div>
                    ))}
                    {changes.length > 60 && (
                      <div className="px-3 py-2 text-[11px] text-ink-muted">
                        Showing first 60 of {formatNumber(changes.length)} changes.
                      </div>
                    )}
                  </div>
                )}
              </div>

              <div className="px-4 py-3 bg-inset/25 flex flex-wrap items-center justify-between gap-3">
                <p className="text-[11px] text-ink-muted">
                  Applying runs in a single database transaction and logs an Admin Audit entry.
                  Discord channels and roles are never edited.
                </p>
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    onClick={() => invalidatePreview()}
                    className="wlm-pressable px-3 py-1.5 rounded-lg text-xs font-semibold bg-canvas hover:bg-hover text-ink border border-line"
                  >
                    Cancel
                  </button>
                  <button
                    type="button"
                    disabled={!preview.can_apply || applying}
                    onClick={() => setConfirmOpen(true)}
                    className="wlm-pressable inline-flex items-center gap-1.5 px-4 py-1.5 rounded-lg text-xs font-semibold bg-sage-fill hover:opacity-90 text-on-accent disabled:opacity-45"
                  >
                    <CheckCircleIcon className="h-4 w-4" aria-hidden="true" />
                    {applying ? 'Applying Import...' : 'Confirm & Apply Import'}
                  </button>
                </div>
              </div>
            </div>
          )}
        </div>
      )}

      <ConfirmDialog
        open={confirmOpen}
        variant={missingRefs.length > 0 ? 'warning' : 'primary'}
        title={`Import configuration into ${guildName || 'this server'}?`}
        description={
          `This applies ${formatNumber(changes.length)} setting change(s) across ` +
          `${formatNumber(preview?.sections_included?.length || 0)} section(s) in one database transaction` +
          (missingRefs.length > 0
            ? ` and skips ${formatNumber(missingRefs.length)} missing Discord channel or role reference(s). `
            : '. ') +
          'No Discord channels, roles, or member records will be modified.'
        }
        confirmLabel="Apply Imported Config"
        busy={applying}
        onConfirm={handleApplyConfirmed}
        onCancel={() => setConfirmOpen(false)}
      />
    </section>
  );
}

export default ConfigPortabilityCard;
