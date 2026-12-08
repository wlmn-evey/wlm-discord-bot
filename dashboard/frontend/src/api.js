export class ApiError extends Error {
  constructor(message, { status = null, code = null, retryAfter = null } = {}) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
    this.retryAfter = retryAfter;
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

  if (skipGuildScope || !path.startsWith('/api/')) {
    return { resolvedPath: path, headerGuildId: explicitGid };
  }

  if (isUnscopedApiPath(path)) {
    if (explicitGid && (path.startsWith('/api/member/') || path.startsWith('/api/public/'))) {
      return {
        resolvedPath: withGuildQuery(path, explicitGid),
        headerGuildId: explicitGid,
      };
    }
    return { resolvedPath: path, headerGuildId: explicitGid };
  }

  const targetGid = explicitGid || activeGuildId;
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
    };
  }

  // Never dump reverse-proxy HTML error pages directly into banners/toasts.
  if (contentType.includes('text/html') || trimmed.startsWith('<')) {
    return {
      detail: enrichRateLimitDetail(fallback, retryAfter, true),
      code: null,
      retryAfter,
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
        };
      }
      return {
        detail: enrichRateLimitDetail(fallback, retryAfter, true),
        code,
        retryAfter,
      };
    }
  } catch {
    // Plain-text error body; keep short non-HTML text or fall back if oversized
    if (trimmed.length <= 300) {
      return {
        detail: enrichRateLimitDetail(trimmed, retryAfter, false),
        code: null,
        retryAfter,
      };
    }
  }

  return {
    detail: enrichRateLimitDetail(fallback, retryAfter, true),
    code: null,
    retryAfter,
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
    const { detail, code, retryAfter } = await extractErrorInfo(response);
    if (response.status === 401 && !suppressUnauthorized && unauthorizedHandler) {
      unauthorizedHandler(detail, code);
    }
    throw new ApiError(detail, { status: response.status, code, retryAfter });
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
    const { detail, code, retryAfter } = await extractErrorInfo(response);
    if (response.status === 401 && !suppressUnauthorized && unauthorizedHandler) {
      unauthorizedHandler(detail, code);
    }
    throw new ApiError(detail, { status: response.status, code, retryAfter });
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
