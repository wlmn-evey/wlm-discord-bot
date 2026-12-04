import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  ApiError,
  apiFetch,
  getActiveGuildId,
  isAbortError,
  setActiveGuildId,
  setUnauthorizedHandler,
} from './api';
import { safeHttpsUrl } from './utils/format';

function mockJsonResponse(body, { status = 200, statusText = 'OK', contentType = 'application/json' } = {}) {
  const textBody = typeof body === 'string' ? body : JSON.stringify(body);
  return {
    ok: status >= 200 && status < 300,
    status,
    statusText,
    headers: new Headers({ 'content-type': contentType }),
    json: async () => (typeof body === 'string' ? JSON.parse(body) : body),
    text: async () => textBody,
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

  it('prefers explicit { guildId } override over activeGuildId (undo-toast cross-guild safety)', async () => {
    const originGuildId = '111111111111111111';
    const newlySelectedGuildId = '222222222222222222';

    // Simulate switching to another server after an Undo toast was queued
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

  it('forwards AbortSignal to fetch and identifies AbortError cleanly', async () => {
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
  });

  it('parses structured JSON ApiError payloads with status and code', async () => {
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
  });

  it('falls back cleanly on reverse-proxy HTML 502 responses without leaking raw markup', async () => {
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
  });

  it('invokes unauthorizedHandler on 401 unless suppressUnauthorized is true', async () => {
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
