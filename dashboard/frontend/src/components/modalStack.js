import { useEffect, useId, useRef } from 'react';

const modalStack = [];

export function pushModal(id) {
  const idx = modalStack.indexOf(id);
  if (idx !== -1) modalStack.splice(idx, 1);
  modalStack.push(id);
}

export function popModal(id) {
  const idx = modalStack.indexOf(id);
  if (idx !== -1) modalStack.splice(idx, 1);
}

export function isTopModal(id) {
  return modalStack.length > 0 && modalStack[modalStack.length - 1] === id;
}

export function hasOpenModal() {
  return modalStack.length > 0;
}

/**
 * Registers an open modal/drawer on a shared LIFO stack and handles Escape
 * strictly for the topmost layer. While `busy` is true, Escape is consumed
 * without closing this modal or leaking to underlying layers.
 */
export function useModalEscape(open, onClose, busy = false) {
  const modalId = useId();
  const onCloseRef = useRef(onClose);
  const busyRef = useRef(busy);

  useEffect(() => {
    onCloseRef.current = onClose;
  }, [onClose]);

  useEffect(() => {
    busyRef.current = busy;
  }, [busy]);

  useEffect(() => {
    if (!open) return undefined;
    pushModal(modalId);
    const onKeyDown = (e) => {
      if (e.key !== 'Escape') return;
      if (!isTopModal(modalId)) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      if (!busyRef.current) {
        onCloseRef.current?.();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => {
      window.removeEventListener('keydown', onKeyDown, true);
      popModal(modalId);
    };
  }, [open, modalId]);
}
