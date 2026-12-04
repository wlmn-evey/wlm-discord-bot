/**
 * Shared WAI-ARIA keyboard handler for horizontal tablists and radiogroups.
 * Supports ArrowRight/ArrowDown (next), ArrowLeft/ArrowUp (prev), Home, and End,
 * wrapping cleanly and moving focus to the newly activated control.
 */
export function handleRovingKeyDown(event, items, currentIndex, onSelect, itemRefs, options = {}) {
  const { vertical = false } = options;
  if (!items || items.length === 0) return;

  let nextIndex = null;
  if (event.key === 'ArrowRight' || (vertical && event.key === 'ArrowDown')) {
    nextIndex = (currentIndex + 1) % items.length;
  } else if (event.key === 'ArrowLeft' || (vertical && event.key === 'ArrowUp')) {
    nextIndex = (currentIndex - 1 + items.length) % items.length;
  } else if (event.key === 'Home') {
    nextIndex = 0;
  } else if (event.key === 'End') {
    nextIndex = items.length - 1;
  }

  if (nextIndex === null) return;
  event.preventDefault();
  onSelect(items[nextIndex], event);
  const el = itemRefs?.current?.[nextIndex];
  if (el && typeof el.focus === 'function') {
    el.focus();
  }
}
