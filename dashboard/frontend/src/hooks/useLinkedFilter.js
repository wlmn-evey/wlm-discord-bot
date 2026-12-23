import { useCallback } from 'react';
import { useSearchParams } from 'react-router-dom';

/**
 * A filter that is kept in the address, such as `?scope=channel`. So a link that says "2 channel
 * flags" opens a page that shows those 2, and whatever someone picks instead is still there after a
 * reload, or when they come back from another page or tab.
 *
 * `setFilter(value, { tab: null })` changes other parts of the address too, where `null` takes a
 * part out. Do that in one call: of two changes at the same moment, the second undoes the first.
 */
export function useLinkedFilter(name, allowed, otherwise) {
  const [params, setParams] = useSearchParams();
  const asked = params.get(name);
  const setFilter = useCallback(
    (value, others = {}) => {
      setParams(
        (current) => {
          const next = new URLSearchParams(current);
          const changes = { ...others, [name]: value === otherwise ? null : value };
          for (const [part, change] of Object.entries(changes)) {
            if (change === null) next.delete(part);
            else next.set(part, change);
          }
          return next;
        },
        { replace: true }
      );
    },
    [name, otherwise, setParams]
  );
  return [allowed.includes(asked) ? asked : otherwise, setFilter];
}
