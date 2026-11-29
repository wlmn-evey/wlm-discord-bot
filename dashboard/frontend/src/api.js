const API_BASE = (import.meta.env.VITE_API_BASE_URL || '').replace(/\/$/, '');

let unauthorizedHandler = null;

export function setUnauthorizedHandler(handler) {
  unauthorizedHandler = handler;
}

export function apiUrl(path) {
  return `${API_BASE}${path}`;
}

async function extractErrorDetail(response) {
  let detail = response.statusText || `HTTP ${response.status}`;
  const rawText = await response.text().catch(() => '');
  if (rawText) {
    try {
      const data = JSON.parse(rawText);
      if (data && (data.error || data.detail)) {
        detail = data.error || data.detail;
      } else {
        detail = rawText.trim();
      }
    } catch {
      detail = rawText.trim();
    }
  }
  return detail;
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
    const detail = await extractErrorDetail(response);
    if (response.status === 401 && !suppressUnauthorized && unauthorizedHandler) {
      unauthorizedHandler(detail);
    }
    const err = new Error(detail);
    err.status = response.status;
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
    const detail = await extractErrorDetail(response);
    if (response.status === 401 && !suppressUnauthorized && unauthorizedHandler) {
      unauthorizedHandler(detail);
    }
    const err = new Error(detail);
    err.status = response.status;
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
