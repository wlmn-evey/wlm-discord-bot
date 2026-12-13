import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  ApiError,
  apiDownload,
  apiFetch,
  cancelOnboardingGrandfatherJob,
  clearRehearsalEvents,
  clearRehearsalStaged,
  completeOnboardingSetup,
  deleteRehearsalStaged,
  deleteXpLevelReward,
  executeRehearsalGoLive,
  getActiveGuildId,
  getGuildMetadata,
  getOnboardingDiscovery,
  getOnboardingGrandfatherJob,
  getRehearsalEvents,
  getRehearsalStaged,
  getRehearsalStatus,
  getXpLevelRewards,
  guildPath,
  isAbortError,
  previewOnboardingGrandfather,
  provisionChannel,
  provisionRole,
  resolveApiPath,
  runOnboardingGrandfather,
  saveXpLevelReward,
  setActiveGuildId,
  setRehearsalMode,
  setUnauthorizedHandler,
  simulateRehearsalMember,
  simulateRehearsalSweeps,
  stageRehearsalAction,
  testPronounRegex,
  withGuildQuery,
} from './api';
import { SANDBOX_GUILD_ID, resetSandboxState } from './sandbox';
import { safeHttpsUrl } from './utils/format';

function mockJsonResponse(
  body,
  { status = 200, statusText = 'OK', contentType = 'application/json', headers = {} } = {}
) {
  const textBody = typeof body === 'string' ? body : JSON.stringify(body);
  const allHeaders = new Headers({ 'content-type': contentType, ...headers });
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText,
    headers: allHeaders,
    json: async () => (typeof body === 'string' ? JSON.parse(body) : body),
    text: async () => textBody,
    blob: async () => new Blob([textBody], { type: contentType }),
  };
}

describe('apiFetch guild scoping, AbortSignal, and ApiError parsing', () => {
  const originalFetch = globalThis.fetch;

  beforeEach(() => {
    setActiveGuildId(null);
    setUnauthorizedHandler(null);
    globalThis.fetch = vi.fn();
  });

  afterEach(() => {
    setActiveGuildId(null);
    setUnauthorizedHandler(null);
    globalThis.fetch = originalFetch;
  });

  it('uses activeGuildId by default for X-WLM-Guild-Id and guild-scoped URLs', async () => {
    setActiveGuildId('111111111111111111');
    expect(getActiveGuildId()).toBe('111111111111111111');
    globalThis.fetch.mockResolvedValueOnce(mockJsonResponse({ ok: true }));

    const result = await apiFetch('/api/overview');

    expect(result).toEqual({ ok: true });
    expect(globalThis.fetch).toHaveBeenCalledTimes(1);
    const [url, init] = globalThis.fetch.mock.calls[0];
    expect(url).toBe('/api/guilds/111111111111111111/overview');
    expect(init.headers['X-WLM-Guild-Id']).toBe('111111111111111111');
    expect(init.headers['X-Requested-With']).toBe('fetch');
  });

  it('rejects missing targetGid on guild-required staff paths before issuing fetch', async () => {
    setActiveGuildId(null);

    await expect(apiFetch('/api/overview')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(400);
      expect(err.code).toBe('missing_guild_scope');
      return true;
    });
    expect(globalThis.fetch).not.toHaveBeenCalled();
  });

  it('rejects invalid snowflake values in setActiveGuildId and resolveApiPath', () => {
    setActiveGuildId('not-a-snowflake');
    expect(getActiveGuildId()).toBeNull();
    setActiveGuildId('12345');
    expect(getActiveGuildId()).toBeNull();
    setActiveGuildId('  111111111111111111  ');
    expect(getActiveGuildId()).toBe('111111111111111111');

    expect(resolveApiPath('/api/overview', { skipGuildScope: true })).toEqual({
      resolvedPath: '/api/overview',
      headerGuildId: null,
    });
    expect(
      resolveApiPath('/api/member/portal?tab=xp', { guildId: '222222222222222222' })
    ).toEqual({
      resolvedPath: '/api/member/portal?tab=xp&guild_id=222222222222222222',
      headerGuildId: '222222222222222222',
    });
    expect(() => resolveApiPath('/api/member/portal', { guildId: 'bad-id' })).toThrow(ApiError);
  });

  it('never falls back to the primary server for malformed or conflicting portal selectors', async () => {
    setActiveGuildId('111111111111111111');
    for (const path of ['/api/member/privacy/delete', '/api/public/privacy/request']) {
      for (const id of ['', 'bad-id', '000000000000000000', '9223372036854775808', Number.MAX_SAFE_INTEGER + 1]) {
        await expect(apiFetch(path, { method: 'POST', guildId: id }))
          .rejects.toMatchObject({ code: 'invalid_guild_scope' });
      }
      for (const query of ['guild_id=', 'guild_id=bad', 'guild_id=111111111111111111&guild_id=222222222222222222']) {
        await expect(apiFetch(`${path}?${query}`, { method: 'POST' }))
          .rejects.toMatchObject({ code: 'invalid_guild_scope' });
      }
      await expect(apiFetch(`${path}?guild_id=111111111111111111`, { guildId: '222222222222222222' }))
        .rejects.toMatchObject({ code: 'invalid_guild_scope' });
      expect(resolveApiPath(path)).toEqual({ resolvedPath: path, headerGuildId: null });
    }
    expect(globalThis.fetch).not.toHaveBeenCalled();
  });

  it('builds guild-scoped routes and query strings via guildPath and withGuildQuery', () => {
    expect(guildPath('111111111111111111', '/roles-permissions?user=42')).toBe(
      '/g/111111111111111111/roles-permissions?user=42'
    );
    expect(guildPath('111111111111111111', 'channels')).toBe('/g/111111111111111111/channels');
    expect(guildPath('111111111111111111', '/')).toBe('/g/111111111111111111');
    expect(guildPath('invalid', '/members')).toBe('/members');
    expect(guildPath(null, '')).toBe('/');

    expect(withGuildQuery('/portal', '111111111111111111')).toBe(
      '/portal?guild_id=111111111111111111'
    );
    expect(withGuildQuery('/portal?tab=xp#top', '111111111111111111')).toBe(
      '/portal?tab=xp&guild_id=111111111111111111#top'
    );
    expect(
      withGuildQuery('/portal?guild_id=999999999999999999', '111111111111111111')
    ).toBe('/portal?guild_id=999999999999999999');
    expect(withGuildQuery('/portal', 'invalid')).toBe('/portal');
  });

  it('prefers explicit { guildId } override over activeGuildId (undo-toast cross-guild safety)', async () => {
    const originGuildId = '111111111111111111';
    const newlySelectedGuildId = '222222222222222222';

    setActiveGuildId(newlySelectedGuildId);
    globalThis.fetch.mockResolvedValueOnce(mockJsonResponse({ reverted: true }));

    await apiFetch('/api/welcome-wagon/queue/999888777666555444/revert', {
      method: 'POST',
      guildId: originGuildId,
    });

    const [url, init] = globalThis.fetch.mock.calls[0];
    expect(url).toBe(
      `/api/guilds/${originGuildId}/welcome-wagon/queue/999888777666555444/revert`
    );
    expect(init.headers['X-WLM-Guild-Id']).toBe(originGuildId);
    expect(init.headers['X-WLM-Guild-Id']).not.toBe(newlySelectedGuildId);
  });

  it('omits Content-Type header for FormData bodies while setting application/json for string bodies', async () => {
    setActiveGuildId('111111111111111111');
    const form = new FormData();
    form.append('file', 'abc');

    globalThis.fetch.mockResolvedValueOnce(mockJsonResponse({ uploaded: true }));
    await apiFetch('/api/config/upload', { method: 'POST', body: form });
    const [, formInit] = globalThis.fetch.mock.calls[0];
    expect(formInit.headers['Content-Type']).toBeUndefined();

    globalThis.fetch.mockResolvedValueOnce(mockJsonResponse({ saved: true }));
    await apiFetch('/api/config', { method: 'PUT', body: JSON.stringify({ a: 1 }) });
    const [, jsonInit] = globalThis.fetch.mock.calls[1];
    expect(jsonInit.headers['Content-Type']).toBe('application/json');
  });

  it('normalizes offline/network fetch TypeErrors into ApiError while preserving AbortError', async () => {
    const controller = new AbortController();
    const abortErr = new DOMException('The operation was aborted.', 'AbortError');
    globalThis.fetch.mockRejectedValueOnce(abortErr);

    let caught = null;
    try {
      await apiFetch('/api/status', { signal: controller.signal });
    } catch (err) {
      caught = err;
    }

    const [, init] = globalThis.fetch.mock.calls[0];
    expect(init.signal).toBe(controller.signal);
    expect(caught).toBe(abortErr);
    expect(isAbortError(caught)).toBe(true);
    expect(isAbortError(new Error('network error'))).toBe(false);

    globalThis.fetch.mockRejectedValueOnce(new TypeError('Failed to fetch'));
    await expect(apiFetch('/api/status')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(0);
      expect(err.code).toBe('network_error');
      expect(err.message).toContain('Unable to reach the server');
      return true;
    });
  });

  it('rejects unexpected HTML 200 proxy responses cleanly instead of throwing SyntaxError', async () => {
    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse('<!doctype html><html><body>Captive Portal</body></html>', {
        status: 200,
        contentType: 'text/html; charset=utf-8',
      })
    );

    await expect(apiFetch('/api/status')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(200);
      expect(err.code).toBe('invalid_response');
      expect(err.message).not.toContain('<html>');
      return true;
    });
  });

  it('handles empty 200 bodies cleanly as null', async () => {
    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse('', { status: 200, contentType: 'application/json' })
    );
    await expect(apiFetch('/api/status')).resolves.toBeNull();
  });

  it('parses structured JSON ApiError payloads and enriches HTTP 429 with Retry-After', async () => {
    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse(
        { error: 'Donations are disabled on this server.', code: 'donations_not_enabled_for_guild' },
        { status: 403, statusText: 'Forbidden' }
      )
    );

    await expect(apiFetch('/api/member/donations/status')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err).toBeInstanceOf(Error);
      expect(err.message).toBe('Donations are disabled on this server.');
      expect(err.status).toBe(403);
      expect(err.code).toBe('donations_not_enabled_for_guild');
      return true;
    });

    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse(
        { error: 'Rate limit exceeded', code: 'rate_limited' },
        { status: 429, statusText: 'Too Many Requests', headers: { 'Retry-After': '45' } }
      )
    );

    await expect(apiFetch('/api/status')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(429);
      expect(err.retryAfter).toBe(45);
      expect(err.message).toContain('45 seconds');
      return true;
    });

    const futureDate = new Date(Date.now() + 180_000).toUTCString();
    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse('', {
        status: 429,
        statusText: 'Too Many Requests',
        contentType: 'text/plain',
        headers: { 'Retry-After': futureDate },
      })
    );
    await expect(apiFetch('/api/status')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(429);
      expect(err.retryAfter).toBeGreaterThanOrEqual(120);
      expect(err.message).toMatch(/minutes?/);
      return true;
    });
  });

  it('falls back cleanly on reverse-proxy HTML 502 and oversized (>300 char) plain-text errors', async () => {
    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse('<html><body><h1>502 Bad Gateway</h1></body></html>', {
        status: 502,
        statusText: 'Bad Gateway',
        contentType: 'text/html; charset=utf-8',
      })
    );

    await expect(apiFetch('/api/status')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(502);
      expect(err.code).toBeNull();
      expect(err.message).toContain('temporarily unavailable');
      expect(err.message).not.toContain('<html>');
      return true;
    });

    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse('x'.repeat(350), {
        status: 500,
        statusText: 'Internal Server Error',
        contentType: 'text/plain',
      })
    );

    await expect(apiFetch('/api/status')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(500);
      expect(err.message).toContain('unexpected error');
      expect(err.message.length).toBeLessThan(120);
      return true;
    });
  });

  it('invokes unauthorizedHandler on 401 unless suppressUnauthorized is true', async () => {
    setActiveGuildId('111111111111111111');
    const onUnauth = vi.fn();
    setUnauthorizedHandler(onUnauth);

    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse({ detail: 'Session expired', code: 'session_expired' }, { status: 401 })
    );
    await expect(apiFetch('/api/overview')).rejects.toThrow('Session expired');
    expect(onUnauth).toHaveBeenCalledWith('Session expired', 'session_expired');

    onUnauth.mockClear();
    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse({ detail: 'Not signed in' }, { status: 401 })
    );
    await expect(apiFetch('/api/member/me', { suppressUnauthorized: true })).rejects.toThrow(
      'Not signed in'
    );
    expect(onUnauth).not.toHaveBeenCalled();
  });

  it('returns null for HTTP 204 No Content', async () => {
    globalThis.fetch.mockResolvedValueOnce({
      ok: true,
      status: 204,
      statusText: 'No Content',
      headers: new Headers(),
      json: vi.fn(),
      text: vi.fn(),
    });

    const result = await apiFetch('/api/auth/logout', { method: 'POST' });
    expect(result).toBeNull();
  });

  it('handles apiDownload 401 handler, error payloads, and network errors cleanly', async () => {
    setActiveGuildId('111111111111111111');
    const onUnauth = vi.fn();
    setUnauthorizedHandler(onUnauth);

    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse({ error: 'Re-authenticate to export', code: 'session_expired' }, { status: 401 })
    );
    await expect(apiDownload('/api/audit-log/export.csv')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(401);
      expect(err.message).toBe('Re-authenticate to export');
      return true;
    });
    expect(onUnauth).toHaveBeenCalledWith('Re-authenticate to export', 'session_expired');

    onUnauth.mockClear();
    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse({ error: 'Not authorized' }, { status: 401 })
    );
    await expect(
      apiDownload('/api/audit-log/export.csv', { suppressUnauthorized: true })
    ).rejects.toThrow('Not authorized');
    expect(onUnauth).not.toHaveBeenCalled();

    globalThis.fetch.mockRejectedValueOnce(new TypeError('NetworkError'));
    await expect(apiDownload('/api/audit-log/export.csv')).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(0);
      expect(err.code).toBe('network_error');
      return true;
    });
  });

  it('intercepts apiDownload in Sandbox mode without calling network fetch or unauthorizedHandler', async () => {
    resetSandboxState();
    setActiveGuildId(SANDBOX_GUILD_ID);
    const onUnauth = vi.fn();
    setUnauthorizedHandler(onUnauth);
    globalThis.fetch.mockClear();
    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});

    try {
      const membersFilename = await apiDownload('/api/members/directory.csv?limit=50', {
        filenameFallback: 'members.csv',
      });
      expect(membersFilename).toBe('northwind-makers-members-sandbox-partial.csv');

      const auditMeta = await apiDownload('/api/audit-log/export.csv', {
        filenameFallback: 'audit.csv',
        returnMeta: true,
      });
      expect(auditMeta.filename).toBe('northwind-makers-audit-log-sandbox.csv');
      expect(auditMeta.truncated).toBe(false);
      expect(auditMeta.headers.get('content-type')).toContain('text/csv');

      const backupFilename = await apiDownload('/api/owner/backup', {
        method: 'POST',
        filenameFallback: 'server-bot-backup.json',
      });
      expect(backupFilename).toBe('server-bot-backup.json');

      expect(globalThis.fetch).not.toHaveBeenCalled();
      expect(onUnauth).not.toHaveBeenCalled();
      expect(clickSpy).toHaveBeenCalledTimes(3);
    } finally {
      clickSpy.mockRestore();
    }
  });

  it('intercepts unscoped /api/status in Sandbox mode without calling network fetch', async () => {
    resetSandboxState();
    setActiveGuildId(SANDBOX_GUILD_ID);
    globalThis.fetch.mockClear();

    const status = await apiFetch('/api/status', { suppressUnauthorized: true });
    expect(status.ok).toBe(true);
    expect(status.bot_connected).toBe(true);
    expect(status.rehearsal_sandbox).toBe(true);
    expect(status.missing_config).toEqual([]);
    expect(globalThis.fetch).not.toHaveBeenCalled();
  });
});

describe('safeHttpsUrl', () => {
  it('allows valid https:// URLs and trims surrounding whitespace', () => {
    expect(safeHttpsUrl('https://discord.com/oauth2/authorize?client_id=123')).toBe(
      'https://discord.com/oauth2/authorize?client_id=123'
    );
    expect(safeHttpsUrl('  https://givebutter.com/wlmn  ')).toBe('https://givebutter.com/wlmn');
  });

  it('blocks javascript:, data:, vbscript:, http:, and malformed URLs', () => {
    expect(safeHttpsUrl('javascript:alert(1)')).toBeNull();
    expect(safeHttpsUrl('JAVASCRIPT:alert(document.cookie)')).toBeNull();
    expect(safeHttpsUrl('data:text/html,<script>alert(1)</script>')).toBeNull();
    expect(safeHttpsUrl('vbscript:msgbox(1)')).toBeNull();
    expect(safeHttpsUrl('http://insecure.example.com/invite')).toBeNull();
    expect(safeHttpsUrl('ftp://files.example.com/a.zip')).toBeNull();
    expect(safeHttpsUrl('/relative/path')).toBeNull();
    expect(safeHttpsUrl('')).toBeNull();
    expect(safeHttpsUrl(null)).toBeNull();
    expect(safeHttpsUrl(undefined)).toBeNull();
  });
});

describe('Onboarding, provisioning, metadata, and XP level reward API helpers', () => {
  const originalFetch = globalThis.fetch;

  beforeEach(() => {
    setActiveGuildId('111111111111111111');
    globalThis.fetch = vi.fn();
  });

  afterEach(() => {
    setActiveGuildId(null);
    globalThis.fetch = originalFetch;
  });

  it('attaches structured JSON payload on ApiError.data for 409 conflict and 400 fallback responses', async () => {
    globalThis.fetch.mockResolvedValueOnce(
      mockJsonResponse(
        {
          error: 'Channel #mod-log already exists.',
          code: 'channel_already_exists',
          existing_channel: { id: '444', name: 'mod-log', kind: 'text' },
        },
        { status: 409, statusText: 'Conflict' }
      )
    );

    await expect(provisionChannel({ purpose: 'mod_log', name: 'mod-log' })).rejects.toSatisfy(
      (err) => {
        expect(err).toBeInstanceOf(ApiError);
        expect(err.status).toBe(409);
        expect(err.code).toBe('channel_already_exists');
        expect(err.data?.existing_channel).toEqual({ id: '444', name: 'mod-log', kind: 'text' });
        return true;
      }
    );
  });

  it('calls exact REST routes and payloads for onboarding, metadata, and XP level reward helpers', async () => {
    globalThis.fetch.mockImplementation(async () => mockJsonResponse({ ok: true }));

    await getGuildMetadata('222222222222222222', { fresh: true });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/222222222222222222/guild/metadata?fresh=true',
      expect.objectContaining({ credentials: 'include' })
    );

    await getOnboardingDiscovery();
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/onboarding/discovery',
      expect.objectContaining({ credentials: 'include' })
    );

    await provisionRole({ purpose: 'supporter', name: 'Supporter', color: 0xf1c40f });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/onboarding/provision/role',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ purpose: 'supporter', name: 'Supporter', color: 0xf1c40f }),
      })
    );

    await previewOnboardingGrandfather({ member_role_id: '555' });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/onboarding/grandfather/preview',
      expect.objectContaining({ method: 'POST' })
    );

    await runOnboardingGrandfather({ mode: 'set_cutoff_only' });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/onboarding/grandfather',
      expect.objectContaining({ method: 'POST' })
    );

    await getOnboardingGrandfatherJob('job-123');
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/onboarding/grandfather/job-123',
      expect.any(Object)
    );

    await cancelOnboardingGrandfatherJob('job-123');
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/onboarding/grandfather/job-123',
      expect.objectContaining({ method: 'DELETE' })
    );

    await completeOnboardingSetup({ onboarding_mode: 'existing_server' });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/onboarding/complete',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ onboarding_mode: 'existing_server' }),
      })
    );

    await testPronounRegex({
      pattern: '\\([^/]+/[^/]+\\)',
      dry_run_guild: true,
      candidate_member_role_id: '303',
      scope: 'all_non_staff',
    });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/config/test-pronoun-regex',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({
          pattern: '\\([^/]+/[^/]+\\)',
          dry_run_guild: true,
          candidate_member_role_id: '303',
          scope: 'all_non_staff',
        }),
      })
    );

    await getXpLevelRewards();
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/xp/level-rewards',
      expect.any(Object)
    );

    await saveXpLevelReward({ level: 10, role_id: '305', bonus_coins: 50 });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/xp/level-rewards',
      expect.objectContaining({
        method: 'PUT',
        body: JSON.stringify({ level: 10, role_id: '305', bonus_coins: 50 }),
      })
    );

    await deleteXpLevelReward(10);
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/xp/level-rewards/10',
      expect.objectContaining({ method: 'DELETE' })
    );
  });

  it('calls exact REST routes and payloads for Rehearsal Mode API helpers', async () => {
    globalThis.fetch.mockImplementation(async () => mockJsonResponse({ ok: true }));

    await getRehearsalStatus();
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/status',
      expect.any(Object)
    );

    await setRehearsalMode(true);
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/mode',
      expect.objectContaining({
        method: 'PUT',
        body: JSON.stringify({ enabled: true }),
      })
    );

    await getRehearsalStaged();
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/staged',
      expect.any(Object)
    );

    await stageRehearsalAction({
      action_type: 'create_channel',
      purpose: 'flag_alert',
      payload: { name: 'flag-alerts', kind: 'text' },
    });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/staged',
      expect.objectContaining({ method: 'POST' })
    );

    await deleteRehearsalStaged('stg-9');
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/staged/stg-9',
      expect.objectContaining({ method: 'DELETE' })
    );

    await clearRehearsalStaged();
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/staged',
      expect.objectContaining({ method: 'DELETE' })
    );

    await simulateRehearsalSweeps({ approval_existing_member_policy: 'new_joins_only' });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/simulate/sweeps',
      expect.objectContaining({ method: 'POST' })
    );

    await simulateRehearsalMember({ persona: 'newcomer_no_pronouns', scenario: 'join' });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/simulate/member',
      expect.objectContaining({ method: 'POST' })
    );

    await getRehearsalEvents({ event_type: 'member_join', severity: 'action', limit: 25, offset: 0 });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/events?event_type=member_join&severity=action&limit=25&offset=0',
      expect.any(Object)
    );

    await clearRehearsalEvents();
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/events',
      expect.objectContaining({ method: 'DELETE' })
    );

    await executeRehearsalGoLive({ apply_staged: true, run_instant_cutoff: true });
    expect(globalThis.fetch).toHaveBeenLastCalledWith(
      '/api/guilds/111111111111111111/rehearsal/go-live',
      expect.objectContaining({ method: 'POST' })
    );
  });

  it('intercepts SANDBOX_GUILD_ID requests before network fetch and throws real ApiError on 409', async () => {
    resetSandboxState();
    const meta = await getGuildMetadata(SANDBOX_GUILD_ID);
    expect(meta.guild_name).toBe('Northwind Makers');
    expect(globalThis.fetch).not.toHaveBeenCalled();

    // Direct guild-prefixed path interception also bypasses fetch
    const direct = await apiFetch(`/api/guilds/${SANDBOX_GUILD_ID}/rehearsal/status`);
    expect(direct.rehearsal_mode).toBe(true);
    expect(globalThis.fetch).not.toHaveBeenCalled();

    // Duplicate channel conflict throws real ApiError
    await expect(
      provisionChannel({ purpose: 'mod_log', name: 'mod-log' }, SANDBOX_GUILD_ID)
    ).rejects.toSatisfy((err) => {
      expect(err).toBeInstanceOf(ApiError);
      expect(err.status).toBe(409);
      expect(err.code).toBe('channel_already_exists');
      return true;
    });
    expect(globalThis.fetch).not.toHaveBeenCalled();
  });
});
