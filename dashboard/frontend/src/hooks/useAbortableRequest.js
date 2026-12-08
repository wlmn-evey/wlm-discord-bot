import { useCallback, useEffect, useMemo, useRef } from 'react';

/**
 * Manages an AbortController + monotonically increasing sequence counter for
 * async loaders so rapid filter/tab/guild switches and unmounts automatically
 * abort stale in-flight requests and ignore late responses.
 */
export function useAbortableRequest() {
  const seqRef = useRef(0);
  const abortRef = useRef(null);
  const mountedRef = useRef(true);

  const abort = useCallback(() => {
    seqRef.current += 1;
    if (abortRef.current) {
      abortRef.current.abort();
      abortRef.current = null;
    }
  }, []);

  const begin = useCallback(() => {
    if (abortRef.current) {
      abortRef.current.abort();
    }
    const controller = new AbortController();
    if (!mountedRef.current) {
      controller.abort();
      return {
        signal: controller.signal,
        isCurrent: () => false,
      };
    }
    abortRef.current = controller;
    const seq = ++seqRef.current;
    return {
      signal: controller.signal,
      isCurrent: () =>
        mountedRef.current && !controller.signal.aborted && seq === seqRef.current,
    };
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      abort();
    };
  }, [abort]);

  return useMemo(() => ({ begin, abort }), [begin, abort]);
}
