import { useCallback, useEffect, useRef, useState } from 'react';
import { apiFetch, isAbortError } from '../../api';
import { useAbortableRequest } from '../../hooks/useAbortableRequest';

// All loads, including post-action refreshes, share the same cancellation guard.
// A response belongs only to the search, filters and page that requested it.
export function useModerationQueue(endpoint, refreshTick, {
  query = {},
  active = true,
  delay = 0,
  setOffset,
} = {}) {
  const guard = useAbortableRequest();
  const [result, setResult] = useState(null);
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) {
    if (value !== '' && value != null) params.set(key, String(value));
  }
  const path = params.size ? endpoint + '?' + params : endpoint;
  const currentPath = useRef(path);
  const { offset, limit } = query;
  const accept = useCallback((data) => {
    guard.abort();
    setResult({ path, data });
  }, [guard, path]);

  const refresh = useCallback(async () => {
    if (!active || currentPath.current !== path) return;
    const { signal, isCurrent } = guard.begin();
    setResult((previous) => previous?.error ? null : previous);
    try {
      const data = await apiFetch(path, { signal });
      if (!isCurrent()) return;
      const total = data.total_count ?? data.total;
      if (setOffset && offset > 0 && offset >= total) {
        setOffset(total ? Math.floor((total - 1) / limit) * limit : 0);
        return;
      }
      setResult({ path, data });
    } catch (err) {
      if (isAbortError(err) || !isCurrent()) return;
      setResult({ path, error: err.message || 'Please try again.' });
    }
  }, [active, guard, path, offset, limit, setOffset]);

  useEffect(() => {
    currentPath.current = active ? path : null;
    if (!active) {
      setResult(null);
      return;
    }
    const timer = window.setTimeout(refresh, delay);
    return () => {
      currentPath.current = null;
      window.clearTimeout(timer);
      guard.abort();
    };
  }, [active, path, delay, refresh, refreshTick, guard]);

  return { ...(result?.path === path ? result : null), refresh, accept };
}
