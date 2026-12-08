import { createPortal } from 'react-dom';

/**
 * Renders modals, drawers, and floating bars directly into `document.body` so
 * `position: fixed` overlays are never clipped or repositioned by scrollable
 * containers, `overflow-hidden` ancestors, or CSS transforms.
 */
function ModalPortal({ children }) {
  if (typeof document === 'undefined' || !document.body) {
    return children;
  }
  return createPortal(children, document.body);
}

export default ModalPortal;
