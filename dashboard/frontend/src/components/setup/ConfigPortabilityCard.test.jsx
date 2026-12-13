import React from 'react';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import * as api from '../../api';
import { ToastProvider } from '../../context/ToastProvider';
import {
  SANDBOX_GUILD_ID,
  handleSandboxApiDownload,
  handleSandboxApiFetch,
  resetSandboxState,
} from '../../sandbox';
import ConfigPortabilityCard from './ConfigPortabilityCard';

const GUILD_ID = '555111222333444555';

const SAMPLE_PORTABLE_JSON = JSON.stringify({
  format: 'wlm-guild-config-v1',
  source_guild_name: 'Source Makers',
  discord_reference_names: {
    channels: { '111111111111111111': '#mod-logs' },
    categories: {},
    roles: { '222222222222222222': '@Moderator' },
  },
  guild_settings: {
    welcome_graduation_threshold: 75,
    mod_log_channel_id: '111111111111111111',
    pronoun_regex: '\\([^/\\)]+/[^/\\)]+\\)',
  },
});

function renderCard(props = {}) {
  return render(
    <ToastProvider>
      <ConfigPortabilityCard
        guildId={GUILD_ID}
        guildName="Oakridge Makers"
        rehearsalMode={false}
        {...props}
      />
    </ToastProvider>
  );
}

describe('ConfigPortabilityCard', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('downloads portable guild config JSON when clicking Export Config JSON', async () => {
    const user = userEvent.setup();
    const exportSpy = vi
      .spyOn(api, 'exportGuildConfig')
      .mockResolvedValue('wlm-guild-config-oakridge-2026-12-09.json');

    renderCard();

    await user.click(screen.getByRole('button', { name: /Export Config JSON/i }));

    await waitFor(() => {
      expect(exportSpy).toHaveBeenCalledWith(GUILD_ID);
    });
    expect(
      await screen.findByText(/Exported sanitized server configuration/i)
    ).toBeInTheDocument();
  });

  it('shows a clear parse error on malformed JSON without calling preview API', async () => {
    const user = userEvent.setup();
    const previewSpy = vi.spyOn(api, 'previewGuildConfigImport');

    renderCard({ defaultImportOpen: true });

    const textarea = screen.getByLabelText(/Portable Configuration JSON/i);
    fireEvent.change(textarea, { target: { value: '{not valid json' } });

    await user.click(screen.getByRole('button', { name: /Preview Diff \(Dry Run\)/i }));

    expect(await screen.findByRole('alert')).toHaveTextContent(/could not be parsed/i);
    expect(previewSpy).not.toHaveBeenCalled();
  });

  it('runs dry-run diff preview, surfaces missing Discord refs, and blocks apply when policy is reject', async () => {
    const user = userEvent.setup();
    const previewSpy = vi.spyOn(api, 'previewGuildConfigImport').mockResolvedValue({
      valid: true,
      format: 'wlm-guild-config-v1',
      source_guild_name: 'Source Makers',
      missing_ref_policy: 'reject',
      discord_cache_available: true,
      rehearsal_mode: false,
      sections_included: ['guild_settings'],
      changes: [
        {
          section: 'guild_settings',
          field: 'welcome_graduation_threshold',
          before: 50,
          after: 75,
        },
      ],
      missing_discord_refs: [
        {
          section: 'guild_settings',
          field: 'mod_log_channel_id',
          kind: 'channel',
          id: '111111111111111111',
          expected_name: '#mod-logs',
          reason: 'Channel was not found on the target Discord server.',
        },
      ],
      warnings: [
        "1 Discord channel, category, or role reference(s) do not exist on this server. Import is blocked while missing_ref_policy is 'reject'.",
      ],
      can_apply: false,
    });

    renderCard({ defaultImportOpen: true });

    await user.selectOptions(screen.getByLabelText(/Missing Discord IDs Policy/i), 'reject');
    fireEvent.change(screen.getByLabelText(/Portable Configuration JSON/i), {
      target: { value: SAMPLE_PORTABLE_JSON },
    });

    await user.click(screen.getByRole('button', { name: /Preview Diff \(Dry Run\)/i }));

    await waitFor(() => {
      expect(previewSpy).toHaveBeenCalledWith(
        expect.objectContaining({ missing_ref_policy: 'reject' }),
        GUILD_ID
      );
    });

    expect(await screen.findByText(/^Blocked$/)).toBeInTheDocument();
    expect(screen.getByText(/was #mod-logs/i)).toBeInTheDocument();
    expect(screen.getByText('welcome_graduation_threshold')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Confirm & Apply Import/i })).toBeDisabled();
  });

  it('discards a preview when the document changes before its response arrives', async () => {
    const user = userEvent.setup();
    let resolvePreview;
    vi.spyOn(api, 'previewGuildConfigImport').mockImplementation(
      () => new Promise((resolve) => { resolvePreview = resolve; })
    );
    renderCard({ defaultImportOpen: true });
    const editor = screen.getByLabelText(/Portable Configuration JSON/i);
    fireEvent.change(editor, { target: { value: SAMPLE_PORTABLE_JSON } });
    await user.click(screen.getByRole('button', { name: /Preview Diff/i }));
    fireEvent.change(editor, { target: { value: '{"format":"wlm-guild-config-v1"}' } });
    resolvePreview({ valid: true, can_apply: true, sections_included: [], changes: [] });
    await waitFor(() => expect(screen.getByRole('button', { name: /Preview Diff/i })).toBeEnabled());
    expect(screen.queryByRole('button', { name: /Confirm & Apply Import/i })).toBeNull();
  });

  it('confirms and applies a validated preview via ConfirmDialog and triggers onImported', async () => {
    const user = userEvent.setup();
    const onImported = vi.fn().mockResolvedValue(undefined);

    vi.spyOn(api, 'previewGuildConfigImport').mockResolvedValue({
      valid: true,
      format: 'wlm-guild-config-v1',
      source_guild_name: 'Source Makers',
      missing_ref_policy: 'skip_missing',
      discord_cache_available: true,
      rehearsal_mode: true,
      sections_included: ['guild_settings', 'xp'],
      changes: [
        {
          section: 'guild_settings',
          field: 'welcome_graduation_threshold',
          before: 50,
          after: 75,
        },
      ],
      missing_discord_refs: [
        {
          section: 'guild_settings',
          field: 'mod_log_channel_id',
          kind: 'channel',
          id: '111111111111111111',
          expected_name: '#mod-logs',
          reason: 'Channel was not found on the target Discord server.',
        },
      ],
      warnings: ['Rehearsal Mode is active on this server.'],
      can_apply: true,
    });

    const applySpy = vi.spyOn(api, 'applyGuildConfigImport').mockResolvedValue({
      ok: true,
      format: 'wlm-guild-config-v1',
      missing_ref_policy: 'skip_missing',
      rehearsal_mode: true,
      sections_applied: ['guild_settings', 'xp'],
      changes_applied: 1,
      skipped_discord_refs: [
        {
          section: 'guild_settings',
          field: 'mod_log_channel_id',
          kind: 'channel',
          id: '111111111111111111',
          expected_name: '#mod-logs',
          reason: 'Channel was not found on the target Discord server.',
        },
      ],
      warnings: [],
    });

    renderCard({ defaultImportOpen: true, rehearsalMode: true, onImported });

    expect(screen.getByText(/Rehearsal Safe/i)).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText(/Portable Configuration JSON/i), {
      target: { value: SAMPLE_PORTABLE_JSON },
    });
    await user.click(screen.getByRole('button', { name: /Preview Diff \(Dry Run\)/i }));

    const applyTrigger = await screen.findByRole('button', {
      name: /Confirm & Apply Import/i,
    });
    expect(applyTrigger).toBeEnabled();
    await user.click(applyTrigger);

    const dialogConfirm = await screen.findByRole('button', {
      name: /Apply Imported Config/i,
    });
    await user.click(dialogConfirm);

    await waitFor(() => {
      expect(applySpy).toHaveBeenCalledWith(
        expect.objectContaining({ missing_ref_policy: 'skip_missing' }),
        GUILD_ID
      );
      expect(onImported).toHaveBeenCalledTimes(1);
    });

    expect(
      await screen.findByText(/Imported 2 section\(s\) with 1 setting change\(s\)/i)
    ).toBeInTheDocument();
  });
});

describe('Sandbox portable guild config export/import mock', () => {
  beforeEach(() => {
    resetSandboxState();
  });

  it('exports wlm-guild-config-v1 without secrets/PII, flags missing refs in preview, and applies skip_missing', async () => {
    const exported = await handleSandboxApiFetch({
      path: '/api/config/export',
      resolvedPath: `/api/guilds/${SANDBOX_GUILD_ID}/config/export`,
      method: 'GET',
    });

    expect(exported.format).toBe('wlm-guild-config-v1');
    expect(exported.source_guild_name).toBe('Northwind Makers');
    expect(exported.guild_settings).toBeDefined();
    expect(exported.guild_settings).not.toHaveProperty('flag_notify_user_ids');
    expect(exported.discord_reference_names).toBeDefined();

    const download = await handleSandboxApiDownload({
      path: '/api/config/export',
      resolvedPath: `/api/guilds/${SANDBOX_GUILD_ID}/config/export`,
    });
    expect(download.filename).toContain('wlm-guild-config');

    const incoming = {
      ...exported,
      guild_settings: {
        ...exported.guild_settings,
        welcome_graduation_threshold: 88,
        mod_log_channel_id: '777777777777777777',
      },
      discord_reference_names: {
        channels: { '777777777777777777': '#foreign-mod-log' },
        categories: {},
        roles: {},
      },
    };

    const rejectPreview = await handleSandboxApiFetch({
      path: '/api/config/import/preview',
      resolvedPath: `/api/guilds/${SANDBOX_GUILD_ID}/config/import/preview`,
      method: 'POST',
      body: { config: incoming, missing_ref_policy: 'reject' },
    });
    expect(rejectPreview.can_apply).toBe(false);
    expect(rejectPreview.missing_discord_refs).toHaveLength(1);
    expect(rejectPreview.missing_discord_refs[0].expected_name).toBe('#foreign-mod-log');

    const applied = await handleSandboxApiFetch({
      path: '/api/config/import',
      resolvedPath: `/api/guilds/${SANDBOX_GUILD_ID}/config/import`,
      method: 'POST',
      body: { config: incoming, missing_ref_policy: 'skip_missing' },
    });
    expect(applied.ok).toBe(true);
    expect(applied.skipped_discord_refs).toHaveLength(1);

    const updatedCfg = await handleSandboxApiFetch({
      path: '/api/config',
      resolvedPath: `/api/guilds/${SANDBOX_GUILD_ID}/config`,
      method: 'GET',
    });
    expect(updatedCfg.welcome_graduation_threshold).toBe(88);
    expect(updatedCfg.mod_log_channel_id).toBeNull();
  });
});
