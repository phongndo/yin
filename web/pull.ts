//! A finger pulling down from the bar opens the palette, as pulling down refreshes elsewhere: a
//! touch screen has no ⌘K.

import { createSignal } from "solid-js";

/** How far a pull goes before letting go opens the palette. */
export const PULL = 64;

/** The pull on `bar`: how far it is now, and the touch handlers that make it. */
export function createPull(bar: () => HTMLElement | undefined, open: () => void) {
  const [pull, setPull] = createSignal(0);
  // How far, read as the pull ends: the signal draws the mark, and updates only once flushed.
  let pulled = 0;
  let pullFrom: number | undefined;
  const reset = () => {
    pulled = 0;
    pullFrom = undefined;
    setPull(0);
  };
  const start = (event: TouchEvent) => {
    // Only from the bar itself: what it opened is inside it, and scrolls under a finger. The last
    // pull may not have heard its end, where what it began on is gone.
    reset();
    const target = event.target as Element;
    const onBar = bar()?.contains(target) && !target.closest("[popover]");
    pullFrom = onBar && event.touches.length === 1 ? event.touches[0]!.clientY : undefined;
  };
  const move = (event: TouchEvent) => {
    if (pullFrom === undefined) return;
    pulled = Math.max(0, event.touches[0]!.clientY - pullFrom);
    setPull(pulled);
  };
  const end = () => {
    const far = pulled;
    reset();
    if (far < 10) return;
    // A pull that began on a button is not a tap on it: only the click the pull itself ends with,
    // at once and on the bar, is let go.
    const until = performance.now() + 100;
    const swallow = (event: Event) => {
      if (performance.now() < until && (event.target as Element | null)?.closest?.("header.bar"))
        event.stopPropagation();
    };
    addEventListener("click", swallow, { capture: true, once: true });
    setTimeout(() => removeEventListener("click", swallow, { capture: true }), 100);
    if (far >= PULL) open();
  };
  return { pull, start, move, end, cancel: reset };
}
