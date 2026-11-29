const API_BASE = (import.meta.env.VITE_API_BASE_URL || '').replace(/\/$/, '');

let unauthorizedHandler = null;

export function setUnauthorizedHandler(handler) {
  unauthorizedHandler = handler;
}

export function apiUrl(path) {
  return `${API_BASE}${path}`;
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
