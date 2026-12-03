const API_BASE = (import.meta.env.VITE_API_BASE_URL || '').replace(/\/$/, '');

let unauthorizedHandler = null;

export function setUnauthorizedHandler(handler) {
  unauthorizedHandler = handler;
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

async function extractErrorInfo(response) {
  const fallback = fallbackHttpMessage(response.status, response.statusText);
  const contentType = (response.headers.get('content-type') || '').toLowerCase();
  const rawText = await response.text().catch(() => '');
  const trimmed = rawText.trim();

  if (!trimmed) {
    return { detail: fallback, code: null };
  }

  // Never dump reverse-proxy HTML error pages directly into banners/toasts.
  if (contentType.includes('text/html') || trimmed.startsWith('<')) {
    return { detail: fallback, code: null };
  }

  try {
    const data = JSON.parse(trimmed);
    if (data && typeof data === 'object') {
      const msg = data.error || data.detail || data.message;
      const code = typeof data.code === 'string' ? data.code : null;
      if (typeof msg === 'string' && msg.trim()) {
        return { detail: msg.trim(), code };
      }
      return { detail: fallback, code };
    }
  } catch {
    // Plain-text error body; keep short non-HTML text or fall back if oversized
    if (trimmed.length <= 300) {
      return { detail: trimmed, code: null };
    }
  }

  return { detail: fallback, code: null };
}

export async function apiFetch(path, options = {}) {
  const {
    headers = {},
    credentials = 'include',
    suppressUnauthorized = false,
    ...rest
  } = options;

  const mergedHeaders = {
    'X-Requested-With': 'fetch',
    ...headers,
  };

  if (
    rest.body !== undefined &&
    !(rest.body instanceof FormData) &&
    !Object.keys(mergedHeaders).some((k) => k.toLowerCase() === 'content-type')
  ) {
    mergedHeaders['Content-Type'] = 'application/json';
  }

  const response = await fetch(apiUrl(path), {
    ...rest,
    credentials,
    headers: mergedHeaders,
  });

  if (!response.ok) {
    const { detail, code } = await extractErrorInfo(response);
    if (response.status === 401 && !suppressUnauthorized && unauthorizedHandler) {
      unauthorizedHandler(detail, code);
    }
    const err = new Error(detail);
    err.status = response.status;
    err.code = code;
    throw err;
  }

  if (response.status === 204) {
    return null;
  }
  return response.json();
}

/**
 * Download a binary/CSV file over authenticated fetch without navigating away from the SPA.
 */
export async function apiDownload(path, options = {}) {
  const {
    method = 'GET',
    headers = {},
    filenameFallback = 'download',
    suppressUnauthorized = false,
  } = options;

  const response = await fetch(apiUrl(path), {
    method,
    credentials: 'include',
    headers: {
      'X-Requested-With': 'fetch',
      ...headers,
    },
  });

  if (!response.ok) {
    const { detail, code } = await extractErrorInfo(response);
    if (response.status === 401 && !suppressUnauthorized && unauthorizedHandler) {
      unauthorizedHandler(detail, code);
    }
    const err = new Error(detail);
    err.status = response.status;
    err.code = code;
    throw err;
  }

  const disposition = response.headers.get('Content-Disposition') || '';
  const match = disposition.match(/filename="?([^";\n]+)"?/i);
  const filename = match?.[1] || filenameFallback;

  const blob = await response.blob();
  const objectUrl = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = objectUrl;
  link.download = filename;
  document.body.appendChild(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(objectUrl), 1500);
  return filename;
}
