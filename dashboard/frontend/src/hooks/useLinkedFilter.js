import { useSearchParams } from 'react-router-dom';

/**
 * The filter a link asked this page to start with, such as `?scope=channel`, so that a link which
 * says "2 channel flags" opens a page that shows those 2. Use it as the first value of the filter.
 */
export function useLinkedFilter(name, allowed, otherwise) {
  const [params] = useSearchParams();
  const asked = params.get(name);
  return allowed.includes(asked) ? asked : otherwise;
}
