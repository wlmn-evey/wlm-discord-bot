import { SANDBOX_GUILD_ID, isSandboxGuildId } from './sandbox/constants';
export class ApiError extends Error {
  constructor(message, { status = null, code = null, retryAfter = null, data = null } = {}) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
    this.data = data;
  }
}

export function isAbortError(err) {
  return Boolean(
    err &&
      (err.name === 'AbortError' ||
        err.code === 'ABORT_ERR' ||
        (typeof DOMException !== 'undefined' &&
          err instanceof DOMException &&
          err.name === 'AbortError'))
  );
}

const API_BASE = (import.meta.env.VITE_API_BASE_URL || '').replace(/\/$/, '');

let unauthorizedHandler = null;
let activeGuildId = null;

export function setUnauthorizedHandler(handler) {
  unauthorizedHandler = handler;
}

export function setActiveGuildId(guildId) {
  const normalized =
    guildId !== null && guildId !== undefined && /^\d{15,22}$/.test(String(guildId).trim())
      ? String(guildId).trim()
      : null;
  activeGuildId = normalized;
}

export function getActiveGuildId() {
  return activeGuildId;
}

const UNSCOPED_API_PREFIXES = [
  '/api/guilds/',
  '/api/status',
  '/api/health',
  '/api/auth/',
  '/api/owner/',
  '/api/member/',
  '/api/public/',
  '/api/webhooks/',
];

function isUnscopedApiPath(path) {
  return UNSCOPED_API_PREFIXES.some(
    (prefix) => path === prefix || path.startsWith(prefix) || path.startsWith(`${prefix}?`)
  );
}

/**
 * Build a guild-scoped staff route (`/g/{guildId}{subPath}`) so internal links
 * preserve the active server without bouncing through `localStorage`.
 */
export function guildPath(guildId, subPath = '') {
  const cleanSub =
    !subPath || subPath === '/' ? '' : subPath.startsWith('/') ? subPath : `/${subPath}`;
  if (guildId && /^\d{15,22}$/.test(String(guildId).trim())) {
    return `/g/${String(guildId).trim()}${cleanSub}`;
  }
  return cleanSub || '/';
}

/**
 * Append `?guild_id=` (or `&guild_id=`) to a relative URL path when `guildId` is present.
 */
export function withGuildQuery(path, guildId) {
  if (!guildId || !/^\d{15,22}$/.test(String(guildId).trim())) {
    return path;
  }
  const gid = String(guildId).trim();
  const [base, hash] = path.split('#');
  const [pathname, search = ''] = base.split('?');
  const params = new URLSearchParams(search);
  if (!params.has('guild_id')) {
    params.set('guild_id', gid);
  }
  const qs = params.toString();
  return `${pathname}${qs ? `?${qs}` : ''}${hash ? `#${hash}` : ''}`;
}

// Keep an empty or duplicate selector distinct from an omitted one. Passing
// null for a malformed link would let member actions target the default server.
export function portalGuildId(params) {
  const values = params.getAll('guild_id');
  return values.length > 1 ? '' : values[0] ?? null;
}

export function isPortalGuildId(id) {
  return typeof id === 'string' && /^[1-9]\d{14,18}$/.test(id) && BigInt(id) <= 9223372036854775807n;
}

/**
 * Resolve a relative API path against the currently selected Discord server when calling
 * guild-scoped staff endpoints, or attach `?guild_id=` when an explicit `guildId` is passed
 * for member/public portals.
 */
export function resolveApiPath(path, options = {}) {
  const { guildId, skipGuildScope = false } = options;
  const explicitGid =
    guildId !== null && guildId !== undefined && /^\d{15,22}$/.test(String(guildId).trim())
      ? String(guildId).trim()
      : null;

  const portal = path.startsWith('/api/member/') || path.startsWith('/api/public/');
  if (portal) {
    const queryId = portalGuildId(new URLSearchParams(path.split('?')[1]?.split('#')[0]));
    const unsafeNumber = typeof guildId === 'number' && !Number.isSafeInteger(guildId);
    if (
      (guildId != null && (!isPortalGuildId(explicitGid) || unsafeNumber)) ||
      (queryId != null && (!isPortalGuildId(queryId) || (explicitGid && queryId !== explicitGid)))
    ) {
      throw new ApiError('The Discord server in this link is invalid. Choose a server and try again.', {
        status: 400,
        code: 'invalid_guild_scope',
      });
    }
  }

  if (skipGuildScope || !path.startsWith('/api/')) {
    return { resolvedPath: path, headerGuildId: explicitGid };
  }

  if (isUnscopedApiPath(path)) {
    if (explicitGid && portal) {
      return {
        resolvedPath: withGuildQuery(path, explicitGid),
        headerGuildId: explicitGid,
      };
    }
    return { resolvedPath: path, headerGuildId: explicitGid };
  }

  const urlSandboxFallback =
    typeof window !== 'undefined' &&
    window.location.pathname.startsWith(`/g/${SANDBOX_GUILD_ID}`)
      ? SANDBOX_GUILD_ID
      : null;
  const targetGid = explicitGid || activeGuildId || urlSandboxFallback;
  if (!targetGid) {
    throw new ApiError('No active Discord server is selected for this request.', {
      status: 400,
      code: 'missing_guild_scope',
    });
  }

  const rest = path.slice('/api/'.length);
  return {
    resolvedPath: `/api/guilds/${targetGid}/${rest}`,
    headerGuildId: targetGid,
  };
}

export function apiUrl(path) {
  return `${API_BASE}${path}`;
}

function fallbackHttpMessage(status, statusText) {
  switch (status) {
    case 400:
      return 'Invalid request. Please check your input and try again.';
    case 401:
      return 'Authentication required. Please sign in to continue.';
    case 403:
      return 'You do not have permission to perform this action.';
    case 404:
      return 'The requested resource could not be found.';
    case 409:
      return 'This action could not be completed because of a state conflict.';
    case 413:
      return 'The submitted payload is too large.';
    case 428:
      return 'Step-up confirmation is required before completing this action.';
    case 429:
      return 'Too many requests. Please wait a moment and try again.';
    case 500:
      return 'The server encountered an unexpected error. Please try again.';
    case 502:
    case 503:
    case 504:
      return 'The server is temporarily unavailable. Please try again in a moment.';
    default:
      return statusText || `Request failed (HTTP ${status}).`;
  }
}

function parseRetryAfterSeconds(headerValue) {
  if (!headerValue) return null;
  const trimmed = String(headerValue).trim();
  if (!trimmed) return null;
  if (/^\d+$/.test(trimmed)) {
    const secs = Number.parseInt(trimmed, 10);
    return Number.isFinite(secs) ? Math.max(1, secs) : null;
  }
  const dateMs = Date.parse(trimmed);
  if (Number.isFinite(dateMs)) {
    const deltaSecs = Math.ceil((dateMs - Date.now()) / 1000);
    return Math.max(1, deltaSecs);
  }
  return null;
}

function formatRetryWait(seconds) {
  if (seconds < 120) {
    return `${seconds} second${seconds === 1 ? '' : 's'}`;
  }
  const mins = Math.ceil(seconds / 60);
  return `${mins} minute${mins === 1 ? '' : 's'}`;
}

function enrichRateLimitDetail(detail, retryAfter, isFallback) {
  if (!retryAfter) return detail;
  const wait = formatRetryWait(retryAfter);
  if (isFallback) {
    return `Too many requests. Please wait ${wait} and try again.`;
  }
  if (/\b\d+\s*(second|sec|minute|min|s\b)/i.test(detail)) {
    return detail;
  }
  const punctuated = /[.!?]$/.test(detail) ? detail : `${detail}.`;
  return `${punctuated} Try again in ${wait}.`;
}

async function extractErrorInfo(response) {
  const fallback = fallbackHttpMessage(response.status, response.statusText);
  const contentType = (response.headers?.get?.('content-type') || '').toLowerCase();
  const retryAfter =
    response.status === 429
      ? parseRetryAfterSeconds(response.headers?.get?.('retry-after'))
      : null;
  const rawText =
    typeof response.text === 'function' ? await response.text().catch(() => '') : '';
  const trimmed = rawText.trim();

  if (!trimmed) {
    return {
      detail: enrichRateLimitDetail(fallback, retryAfter, true),
      code: null,
      retryAfter,
      data: null,
    };
  }

  // Never dump reverse-proxy HTML error pages directly into banners/toasts.
  if (contentType.includes('text/html') || trimmed.startsWith('<')) {
    return {
      detail: enrichRateLimitDetail(fallback, retryAfter, true),
      code: null,
      retryAfter,
      data: null,
    };
  }

  try {
    const data = JSON.parse(trimmed);
    if (data && typeof data === 'object') {
      const msg = data.error || data.detail || data.message;
      const code = typeof data.code === 'string' ? data.code : null;
      if (typeof msg === 'string' && msg.trim()) {
        return {
          detail: enrichRateLimitDetail(msg.trim(), retryAfter, false),
          code,
          retryAfter,
          data,
        };
      }
      return {
        detail: enrichRateLimitDetail(fallback, retryAfter, true),
        code,
        retryAfter,
        data,
      };
    }
  } catch {
    // Plain-text error body; keep short non-HTML text or fall back if oversized
    if (trimmed.length <= 300) {
      return {
        detail: enrichRateLimitDetail(trimmed, retryAfter, false),
        code: null,
        retryAfter,
        data: null,
      };
    }
  }

  return {
    detail: enrichRateLimitDetail(fallback, retryAfter, true),
    code: null,
    retryAfter,
    data: null,
  };
}

async function fetchWithNetworkGuard(url, init) {
  try {
    return await fetch(url, init);
  } catch (err) {
    if (isAbortError(err)) {
      throw err;
    }
    throw new ApiError('Unable to reach the server. Check your connection and try again.', {
      status: 0,
      code: 'network_error',
    });
  }
}

async function parseJsonResponse(response) {
  if (response.status === 204 || response.status === 205) {
    return null;
  }

  const contentType = (response.headers?.get?.('content-type') || '').toLowerCase();
  if (contentType.includes('text/html')) {
    throw new ApiError('Received an unexpected response from the server. Please reload and try again.', {
      status: response.status,
      code: 'invalid_response',
    });
  }

  if (typeof response.text === 'function') {
    const raw = (await response.text()).trim();
    if (!raw) {
      return null;
    }
    if (raw.startsWith('<') || (contentType && !contentType.includes('json'))) {
      try {
        return JSON.parse(raw);
      } catch {
        throw new ApiError(
          'Received an unexpected response from the server. Please reload and try again.',
          { status: response.status, code: 'invalid_response' }
        );
      }
    }
    try {
      return JSON.parse(raw);
    } catch {
      throw new ApiError('Received an invalid response from the server. Please try again.', {
        status: response.status,
        code: 'invalid_response',
      });
    }
  }

  if (contentType && !contentType.includes('json')) {
    throw new ApiError('Received an unexpected response from the server. Please reload and try again.', {
      status: response.status,
      code: 'invalid_response',
    });
  }

  try {
    return await response.json();
  } catch {
    throw new ApiError('Received an invalid response from the server. Please try again.', {
      status: response.status,
      code: 'invalid_response',
    });
  }
}

export async function apiFetch(path, options = {}) {
  const {
    headers = {},
    credentials = 'include',
    suppressUnauthorized = false,
    guildId,
    skipGuildScope = false,
    ...rest
  } = options;

  const { resolvedPath, headerGuildId } = resolveApiPath(path, { guildId, skipGuildScope });

  const pathGuildMatch = resolvedPath.match(/^\/api\/guilds\/(\d{15,22})(?:\/|\?|$)/);
  const sandboxRouteActive =
    typeof window !== 'undefined' &&
    (window.location.pathname === '/sandbox' ||
      window.location.pathname.startsWith(`/g/${SANDBOX_GUILD_ID}`));
  const isSandboxStatusCheck =
    (resolvedPath === '/api/status' || resolvedPath.startsWith('/api/status?')) &&
    (isSandboxGuildId(activeGuildId) || sandboxRouteActive);
  const sandboxTargetId = headerGuildId || pathGuildMatch?.[1] || null;
  if (isSandboxGuildId(sandboxTargetId) || isSandboxStatusCheck) {
    let parsedBody = rest.body;
    if (typeof rest.body === 'string' && rest.body.trim()) {
      try {
        parsedBody = JSON.parse(rest.body);
      } catch {
        parsedBody = rest.body;
      }
    }
    const { SandboxHttpError, handleSandboxApiFetch } = await import('./sandbox/sandboxEngine');
    try {
      return await handleSandboxApiFetch({
        path,
        resolvedPath,
        method: rest.method || 'GET',
        body: parsedBody,
        headers,
        signal: rest.signal,
      });
    } catch (err) {
      if (err instanceof SandboxHttpError) {
        throw new ApiError(err.message, {
          status: err.status,
          code: err.code,
          data: err.data,
        });
      }
      throw err;
    }
  }

  const mergedHeaders = {
    'X-Requested-With': 'fetch',
    ...(headerGuildId ? { 'X-WLM-Guild-Id': headerGuildId } : {}),
    ...headers,
  };

  if (
    rest.body !== undefined &&
    !(rest.body instanceof FormData) &&
    !Object.keys(mergedHeaders).some((k) => k.toLowerCase() === 'content-type')
  ) {
    mergedHeaders['Content-Type'] = 'application/json';
  }

  const response = await fetchWithNetworkGuard(apiUrl(resolvedPath), {
    ...rest,
    credentials,
    headers: mergedHeaders,
  });

  if (!response.ok) {
    const { detail, code, retryAfter, data } = await extractErrorInfo(response);
    if (response.status === 401 && !suppressUnauthorized && unauthorizedHandler) {
      unauthorizedHandler(detail, code);
    }
    throw new ApiError(detail, { status: response.status, code, retryAfter, data });
  }

  return parseJsonResponse(response);
}

/**
 * Download a binary/CSV file over authenticated fetch without navigating away from the SPA.
 * Pass `returnMeta: true` to receive `{ filename, headers, truncated }` instead of just `filename`.
 */
export async function apiDownload(path, options = {}) {
  const {
    method = 'GET',
    headers = {},
    filenameFallback = 'download',
    suppressUnauthorized = false,
    guildId,
    skipGuildScope = false,
    signal,
    returnMeta = false,
  } = options;

  const { resolvedPath, headerGuildId } = resolveApiPath(path, { guildId, skipGuildScope });

  const pathGuildMatch = resolvedPath.match(/^\/api\/guilds\/(\d{15,22})(?:\/|\?|$)/);
  const sandboxTargetId =
    headerGuildId ||
    pathGuildMatch?.[1] ||
    (isSandboxGuildId(activeGuildId) ? activeGuildId : null);
  if (isSandboxGuildId(sandboxTargetId)) {
    const { SandboxHttpError, handleSandboxApiDownload } = await import('./sandbox/sandboxEngine');
    let download;
    try {
      download = await handleSandboxApiDownload({
        path,
        resolvedPath,
        method,
        filenameFallback,
        signal,
      });
    } catch (err) {
      if (err instanceof SandboxHttpError) {
        throw new ApiError(err.message, {
          status: err.status,
          code: err.code,
          data: err.data,
        });
      }
      throw err;
    }

    if (
      typeof URL !== 'undefined' &&
      typeof URL.createObjectURL === 'function' &&
      typeof document !== 'undefined'
    ) {
      const objectUrl = URL.createObjectURL(download.blob);
      const link = document.createElement('a');
      link.href = objectUrl;
      link.download = download.filename;
      document.body.appendChild(link);
      link.click();
      link.remove();
      window.setTimeout(() => URL.revokeObjectURL(objectUrl), 1500);
    }

    const simulatedHeaders = new Headers({
      'Content-Type': download.contentType,
      'Content-Disposition': `attachment; filename="${download.filename}"`,
      ...(download.truncated ? { 'X-WLM-Truncated': 'true' } : {}),
    });

    if (returnMeta) {
      return {
        filename: download.filename,
        headers: simulatedHeaders,
        truncated: Boolean(download.truncated),
      };
    }
    return download.filename;
  }

  const response = await fetchWithNetworkGuard(apiUrl(resolvedPath), {
    method,
    credentials: 'include',
    signal,
    headers: {
      'X-Requested-With': 'fetch',
      ...(headerGuildId ? { 'X-WLM-Guild-Id': headerGuildId } : {}),
      ...headers,
    },
  });

  if (!response.ok) {
    const { detail, code, retryAfter, data } = await extractErrorInfo(response);
    if (response.status === 401 && !suppressUnauthorized && unauthorizedHandler) {
      unauthorizedHandler(detail, code);
    }
    throw new ApiError(detail, { status: response.status, code, retryAfter, data });
  }

  const disposition = response.headers.get('Content-Disposition') || '';
  const match = disposition.match(/filename="?([^";\n]+)"?/i);
  const filename = match?.[1] || filenameFallback;
  const truncated =
    (response.headers?.get?.('X-WLM-Truncated') || '').trim().toLowerCase() === 'true';

  const blob = await response.blob();
  const objectUrl = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = objectUrl;
  link.download = filename;
  document.body.appendChild(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(objectUrl), 1500);

  if (returnMeta) {
    return {
      filename,
      headers: response.headers,
      truncated,
    };
  }
  return filename;
}

/**
 * List Automod rule creation and promotion proposals for the active server.
 * Accessible to Welcome Wagon, Moderators, and Admins.
 */
export function getAutomodProposals(status = 'pending', options = {}) {
  const params = new URLSearchParams();
  if (status) {
    params.set('status', status);
  }
  const qs = params.toString();
  return apiFetch(`/api/automod/proposals${qs ? `?${qs}` : ''}`, options);
}

/**
 * Submit a new Automod rule or tier-promotion suggestion for Admin review.
 */
export function createAutomodProposal(payload, options = {}) {
  return apiFetch('/api/automod/proposals', {
    method: 'POST',
    body: JSON.stringify(payload),
    ...options,
  });
}

/**
 * Approve and enact a pending Automod proposal (Admin only).
 */
export function approveAutomodProposal(proposalId, review_note = null, options = {}) {
  const note = typeof review_note === 'string' && review_note.trim() ? review_note.trim() : null;
  return apiFetch(`/api/automod/proposals/${encodeURIComponent(proposalId)}/approve`, {
    method: 'POST',
    body: JSON.stringify({ review_note: note }),
    ...options,
  });
}

/**
 * Reject a pending Automod proposal with an optional review note (Admin only).
 */
export function rejectAutomodProposal(proposalId, review_note = null, options = {}) {
  const note = typeof review_note === 'string' && review_note.trim() ? review_note.trim() : null;
  return apiFetch(`/api/automod/proposals/${encodeURIComponent(proposalId)}/reject`, {
    method: 'POST',
    body: JSON.stringify({ review_note: note }),
    ...options,
  });
}

/**
 * Withdraw a pending Automod proposal (proposer or Admin).
 */
export function withdrawAutomodProposal(proposalId, options = {}) {
  return apiFetch(`/api/automod/proposals/${encodeURIComponent(proposalId)}`, {
    method: 'DELETE',
    ...options,
  });
}

function normalizeGuildOptions(guildIdOrOptions, options = {}) {
  if (guildIdOrOptions && typeof guildIdOrOptions === 'object') {
    return { ...guildIdOrOptions, ...options };
  }
  if (guildIdOrOptions !== undefined && guildIdOrOptions !== null && guildIdOrOptions !== '') {
    return { ...options, guildId: guildIdOrOptions };
  }
  return { ...options };
}

/**
 * Fetch cached (or live Discord when `{ fresh: true }`) metadata for a server:
 * channels, roles, bot permissions, hierarchy ceiling, and guild feature flags.
 */
export function getGuildMetadata(guildId, options = {}) {
  const { fresh = false, ...fetchOpts } = normalizeGuildOptions(guildId, options);
  const qs = fresh ? '?fresh=true' : '';
  return apiFetch(`/api/guild/metadata${qs}`, fetchOpts);
}

/**
 * Auto-discover existing channels, roles, permissions, and readiness metrics for onboarding.
 */
export function getOnboardingDiscovery(guildId, options = {}) {
  return apiFetch('/api/onboarding/discovery', normalizeGuildOptions(guildId, options));
}

/**
 * Create and optionally bind a Discord channel (and optional parent category) with safe overwrites.
 */
export function provisionChannel(payload, guildId, options = {}) {
  return apiFetch('/api/onboarding/provision/channel', {
    method: 'POST',
    body: JSON.stringify(payload),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Create and optionally bind a Discord role positioned safely below the bot's top role.
 */
export function provisionRole(payload, guildId, options = {}) {
  return apiFetch('/api/onboarding/provision/role', {
    method: 'POST',
    body: JSON.stringify(payload),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Dry-run preview of grandfathering existing members before enabling approval gates.
 */
export function previewOnboardingGrandfather(payload, guildId, options = {}) {
  return apiFetch('/api/onboarding/grandfather/preview', {
    method: 'POST',
    body: JSON.stringify(payload || {}),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Execute existing-member grandfathering (instant cutoff or paced Member role backfill job).
 */
export function runOnboardingGrandfather(payload, guildId, options = {}) {
  return apiFetch('/api/onboarding/grandfather', {
    method: 'POST',
    body: JSON.stringify(payload || {}),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Poll progress of a running onboarding grandfathering backfill job.
 */
export function getOnboardingGrandfatherJob(jobId, guildId, options = {}) {
  return apiFetch(
    `/api/onboarding/grandfather/${encodeURIComponent(jobId)}`,
    normalizeGuildOptions(guildId, options)
  );
}

/**
 * Cancel an active onboarding grandfathering backfill job.
 */
export function cancelOnboardingGrandfatherJob(jobId, guildId, options = {}) {
  return apiFetch(`/api/onboarding/grandfather/${encodeURIComponent(jobId)}`, {
    method: 'DELETE',
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Explicitly mark server onboarding setup as complete (and persist onboarding mode).
 */
export function completeOnboardingSetup(payload = {}, guildId, options = {}) {
  return apiFetch('/api/onboarding/complete', {
    method: 'POST',
    body: JSON.stringify(payload || {}),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Dry-run test a pronoun regex against sample nicknames and live guild members.
 * Forwards optional `candidate_member_role_id` and `scope` for onboarding safety previews.
 */
export function testPronounRegex(payload, guildId, options = {}) {
  const body = { ...(payload || {}) };
  if (body.candidate_member_role_id === '') {
    body.candidate_member_role_id = null;
  }
  return apiFetch('/api/config/test-pronoun-regex', {
    method: 'POST',
    body: JSON.stringify(body),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * List configured XP milestone role/coin rewards for the server.
 */
export function getXpLevelRewards(guildId, options = {}) {
  return apiFetch('/api/xp/level-rewards', normalizeGuildOptions(guildId, options));
}

/**
 * Create or update an XP level milestone reward (role and/or bonus coins).
 */
export function saveXpLevelReward(payload, guildId, options = {}) {
  return apiFetch('/api/xp/level-rewards', {
    method: 'PUT',
    body: JSON.stringify(payload),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Delete an XP level milestone reward by level number.
 */
export function deleteXpLevelReward(level, guildId, options = {}) {
  return apiFetch(`/api/xp/level-rewards/${encodeURIComponent(level)}`, {
    method: 'DELETE',
    ...normalizeGuildOptions(guildId, options),
  });
}

// ── Rehearsal Mode & Zero-Risk Onboarding APIs ───────────────────────────────

/**
 * Fetch current Rehearsal Mode status, staged plan counts, Quiet Observation
 * shadow summary, and Go-Live readiness checks.
 */
export function getRehearsalStatus(guildId, options = {}) {
  return apiFetch('/api/rehearsal/status', normalizeGuildOptions(guildId, options));
}

/**
 * Toggle Rehearsal Mode on or off (`{ enabled: boolean }`).
 */
export function setRehearsalMode(enabled, guildId, options = {}) {
  return apiFetch('/api/rehearsal/mode', {
    method: 'PUT',
    body: JSON.stringify({ enabled: Boolean(enabled) }),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * List all staged categories, roles, channels, and panels for the active server.
 */
export function getRehearsalStaged(guildId, options = {}) {
  return apiFetch('/api/rehearsal/staged', normalizeGuildOptions(guildId, options));
}

/**
 * Stage a category, channel, role, or starter panel without touching Discord.
 */
export function stageRehearsalAction(payload, guildId, options = {}) {
  return apiFetch('/api/rehearsal/staged', {
    method: 'POST',
    body: JSON.stringify(payload || {}),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Remove a single staged item from the Rehearsal Plan.
 */
export function deleteRehearsalStaged(id, guildId, options = {}) {
  return apiFetch(`/api/rehearsal/staged/${encodeURIComponent(id)}`, {
    method: 'DELETE',
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Clear all staged items from the Rehearsal Plan.
 */
export function clearRehearsalStaged(guildId, options = {}) {
  return apiFetch('/api/rehearsal/staged', {
    method: 'DELETE',
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Run a zero-write dry-run of pronoun enforcement, missed-join reconciliation,
 * and Welcome Wagon sweeps using current or draft settings.
 */
export function simulateRehearsalSweeps(payload = {}, guildId, options = {}) {
  return apiFetch('/api/rehearsal/simulate/sweeps', {
    method: 'POST',
    body: JSON.stringify(payload || {}),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Simulate a single real member, built-in persona, or custom member across
 * onboarding, enforcement, supporter claim, and command-access scenarios.
 */
export function simulateRehearsalMember(payload = {}, guildId, options = {}) {
  return apiFetch('/api/rehearsal/simulate/member', {
    method: 'POST',
    body: JSON.stringify(payload || {}),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Fetch paginated, filterable Quiet Observation Shadow Log events.
 */
export function getRehearsalEvents(params = {}, guildId, options = {}) {
  if (typeof params === 'string') {
    return apiFetch('/api/rehearsal/events', normalizeGuildOptions(params, options));
  }
  const query = new URLSearchParams();
  if (params && typeof params === 'object') {
    for (const key of ['event_type', 'severity', 'q', 'limit', 'offset']) {
      const val = params[key];
      if (val !== undefined && val !== null && String(val).trim() !== '') {
        query.set(key, String(val));
      }
    }
  }
  const qs = query.toString();
  return apiFetch(
    `/api/rehearsal/events${qs ? `?${qs}` : ''}`,
    normalizeGuildOptions(guildId, options)
  );
}

/**
 * Clear all Quiet Observation Shadow Log events for the active server.
 */
export function clearRehearsalEvents(guildId, options = {}) {
  return apiFetch('/api/rehearsal/events', {
    method: 'DELETE',
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Execute guided, dependency-ordered Go Live (staged categories -> roles ->
 * channels -> setting bindings -> instant grandfathering cutoff -> panels ->
 * exit Rehearsal Mode).
 */
export function executeRehearsalGoLive(payload = {}, guildId, options = {}) {
  return apiFetch('/api/rehearsal/go-live', {
    method: 'POST',
    body: JSON.stringify(payload || {}),
    ...normalizeGuildOptions(guildId, options),
  });
}

// ── Slash Command Diff & Portable Guild Configuration APIs ───────────────────

/**
 * Compare compiled bot slash commands against Discord's live global registry (Bot Owner only,
 * zero Discord writes).
 */
export function getOwnerCommandDiff(options = {}) {
  return apiFetch('/api/owner/commands/diff', options);
}

/**
 * Download a sanitized portable JSON snapshot (`wlm-guild-config-v1`) for the active server.
 */
export function exportGuildConfig(guildId, options = {}) {
  return apiDownload('/api/config/export', {
    method: 'GET',
    filenameFallback: 'wlm-guild-config.json',
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Run a zero-write dry-run validation and diff preview for a portable guild config JSON payload.
 */
export function previewGuildConfigImport(payload, guildId, options = {}) {
  return apiFetch('/api/config/import/preview', {
    method: 'POST',
    body: JSON.stringify(payload || {}),
    ...normalizeGuildOptions(guildId, options),
  });
}

/**
 * Apply a validated portable guild config JSON payload inside a single DB transaction.
 */
export function applyGuildConfigImport(payload, guildId, options = {}) {
  return apiFetch('/api/config/import', {
    method: 'POST',
    body: JSON.stringify(payload || {}),
    ...normalizeGuildOptions(guildId, options),
  });
}
