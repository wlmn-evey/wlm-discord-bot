import { useEffect, useId, useRef } from 'react';

const FOCUSABLE_SELECTOR = [
  'a[href]',
  'area[href]',
  'button:not([disabled])',
  'input:not([disabled]):not([type="hidden"])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  'iframe',
  'object',
  'embed',
  '[contenteditable="true"]',
  '[tabindex]:not([tabindex="-1"])',
].join(', ');

const focusTrapStack = [];

function pushTrap(id) {
  const idx = focusTrapStack.indexOf(id);
  if (idx !== -1) focusTrapStack.splice(idx, 1);
  focusTrapStack.push(id);
}

function popTrap(id) {
  const idx = focusTrapStack.indexOf(id);
  if (idx !== -1) focusTrapStack.splice(idx, 1);
}

function isTopTrap(id) {
  return focusTrapStack.length > 0 && focusTrapStack[focusTrapStack.length - 1] === id;
}

function isElementFocusable(el) {
  if (!(el instanceof HTMLElement)) return false;
  if (el.closest('[inert]') || el.closest('[aria-hidden="true"]')) return false;
  const style = window.getComputedStyle(el);
  if (style.display === 'none' || style.visibility === 'hidden') return false;
  return true;
}

function getFocusableElements(container) {
  if (!container) return [];
  return Array.from(container.querySelectorAll(FOCUSABLE_SELECTOR)).filter(isElementFocusable);
}

/**
 * Lightweight, LIFO-stacked focus trap for modals and drawers.
 * - Saves the previously focused element on open
 * - Focuses `initialFocusRef` (if provided), otherwise the first focusable element,
 *   otherwise the container itself
 * - Cycles Tab / Shift+Tab strictly inside the topmost open trap
 * - Restores focus to the triggering element on close
 */
export function useFocusTrap(containerRef, open, options = {}) {
  const trapId = useId();
  const initialFocusRef = options?.initialFocusRef || null;
  const initialFocusRefHolder = useRef(initialFocusRef);

  useEffect(() => {
    initialFocusRefHolder.current = initialFocusRef;
  }, [initialFocusRef]);

  useEffect(() => {
    if (!open) return undefined;

    const previouslyFocused =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;

    pushTrap(trapId);

    const rafId = window.requestAnimationFrame(() => {
      const container = containerRef.current;
      if (!container) return;

      const preferred = initialFocusRefHolder.current?.current;
      if (preferred instanceof HTMLElement && container.contains(preferred) && isElementFocusable(preferred)) {
        preferred.focus();
        return;
      }

      const focusables = getFocusableElements(container);
      if (focusables.length > 0) {
        focusables[0].focus();
      } else {
        if (!container.hasAttribute('tabindex')) {
          container.setAttribute('tabindex', '-1');
        }
        container.focus();
      }
    });

    const onKeyDown = (e) => {
      if (e.key !== 'Tab') return;
      if (!isTopTrap(trapId)) return;

      const container = containerRef.current;
      if (!container) return;

      const focusables = getFocusableElements(container);
      if (focusables.length === 0) {
        e.preventDefault();
        container.focus();
        return;
      }

      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      const active = document.activeElement;

      if (!container.contains(active)) {
        e.preventDefault();
        (e.shiftKey ? last : first).focus();
        return;
      }

      if (e.shiftKey) {
        if (active === first || active === container) {
          e.preventDefault();
          last.focus();
        }
      } else if (active === last) {
        e.preventDefault();
        first.focus();
      }
    };

    document.addEventListener('keydown', onKeyDown);

    return () => {
      window.cancelAnimationFrame(rafId);
      document.removeEventListener('keydown', onKeyDown);
      popTrap(trapId);
      if (previouslyFocused && previouslyFocused.isConnected && typeof previouslyFocused.focus === 'function') {
        try {
          previouslyFocused.focus();
        } catch {
          // Ignore focus restoration errors if element became unfocusable
        }
      }
    };
  }, [containerRef, open, trapId]);
}

export default useFocusTrap;
