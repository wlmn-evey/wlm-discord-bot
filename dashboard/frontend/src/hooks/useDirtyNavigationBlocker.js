import { useContext, useEffect, useRef } from 'react';
import { UNSAFE_NavigationContext } from 'react-router-dom';

export function resolveTargetPathname(to, currentPathname) {
  if (typeof to === 'string') {
    if (!to) return currentPathname;
    try {
      const base = new URL(currentPathname || '/', 'http://localhost');
      return new URL(to, base).pathname.replace(/\/+$/, '') || '/';
    } catch {
      return to.split(/[?#]/)[0].replace(/\/+$/, '') || '/';
    }
  }
  if (to && typeof to === 'object' && typeof to.pathname === 'string') {
    return to.pathname.replace(/\/+$/, '') || '/';
  }
  return currentPathname;
}

function destinationGuild(to, currentUrl) {
  try {
    const search = typeof to === 'string'
      ? new URL(to, new URL(currentUrl, 'http://localhost')).search
      : to?.search;
    return JSON.stringify(new URLSearchParams(search || '').getAll('guild_id'));
  } catch {
    return null;
  }
}

// The staff console keeps drafts across tab changes. For member forms,
// a different guild on the same path replaces the entire draft.
export function useDirtyNavigationBlocker(
  isDirty, location, onBlock, bypassGuardRef, { watchGuild = false } = {}
) {
  const navCtx = useContext(UNSAFE_NavigationContext);
  const navigator = navCtx?.navigator;
  const onBlockRef = useRef(onBlock);
  onBlockRef.current = onBlock;

  const currentPathname = (location.pathname || '/').replace(/\/+$/, '') || '/';
  const currentFullUrl = `${location.pathname}${location.search || ''}${location.hash || ''}`;
  const lastHistoryStateRef = useRef(
    typeof window !== 'undefined' ? window.history.state : null
  );

  useEffect(() => {
    if (typeof window !== 'undefined') {
      lastHistoryStateRef.current = window.history.state;
    }
  }, [location.pathname, location.search, location.hash]);

  useEffect(() => {
    if (!isDirty || !navigator) return undefined;

    const staysOnPage = (to) =>
      resolveTargetPathname(to, currentPathname) === currentPathname &&
      (!watchGuild || destinationGuild(to, currentFullUrl) === destinationGuild(currentFullUrl, currentFullUrl));

    const origPush = typeof navigator.push === 'function' ? navigator.push : null;
    const origReplace = typeof navigator.replace === 'function' ? navigator.replace : null;
    const origGo = typeof navigator.go === 'function' ? navigator.go : null;

    if (origPush) {
      navigator.push = function guardedPush(to, state, opts) {
        if (bypassGuardRef.current) {
          return origPush.call(navigator, to, state, opts);
        }
        if (staysOnPage(to)) {
          return origPush.call(navigator, to, state, opts);
        }
        onBlockRef.current({
          run: () => origPush.call(navigator, to, state, opts),
        });
        return undefined;
      };
    }

    if (origReplace) {
      navigator.replace = function guardedReplace(to, state, opts) {
        if (bypassGuardRef.current) {
          return origReplace.call(navigator, to, state, opts);
        }
        if (staysOnPage(to)) {
          return origReplace.call(navigator, to, state, opts);
        }
        onBlockRef.current({
          run: () => origReplace.call(navigator, to, state, opts),
        });
        return undefined;
      };
    }

    if (origGo) {
      navigator.go = function guardedGo(delta) {
        if (bypassGuardRef.current || delta === 0) {
          return origGo.call(navigator, delta);
        }
        onBlockRef.current({
          run: () => origGo.call(navigator, delta),
        });
        return undefined;
      };
    }

    const handlePopState = (e) => {
      if (bypassGuardRef.current) return;
      if (staysOnPage(window.location)) return;
      const targetUrl = `${window.location.pathname}${window.location.search || ''}${window.location.hash || ''}`;
      e.stopImmediatePropagation();
      try {
        window.history.pushState(lastHistoryStateRef.current, '', currentFullUrl);
      } catch {
        // Ignore restricted history API contexts
      }
      onBlockRef.current({
        run: () => {
          if (origReplace) {
            origReplace.call(navigator, targetUrl);
          } else if (origPush) {
            origPush.call(navigator, targetUrl);
          }
        },
      });
    };

    window.addEventListener('popstate', handlePopState, true);

    return () => {
      window.removeEventListener('popstate', handlePopState, true);
      if (origPush) navigator.push = origPush;
      if (origReplace) navigator.replace = origReplace;
      if (origGo) navigator.go = origGo;
    };
  }, [isDirty, navigator, currentPathname, currentFullUrl, bypassGuardRef, watchGuild]);
}
