//! Choosing a run of a list's rows by sweeping over them: pressed and dragged with a mouse, or held
//! a moment and then slid with a finger, which otherwise scrolls the list. At the list's edge, or
//! past it, the list scrolls on under the pointer, so a run can be longer than what shows. Escape
//! calls it off.
//!
//! The row is found by where the pointer is, not by what it enters: a finger's events stay with the
//! row it began at, and rows that scroll under a pointer at rest send none.

/** How long a finger holds still before it chooses rather than scrolls; a system's own is longer. */
const HOLD = 350;
/** How far a finger may stray and still be held, or a mouse and still be a click. */
const STRAY = 6;
/** How near the list's edge it scrolls, and how fast at most: pixels, and pixels a millisecond. */
const EDGE = 22;
const FASTEST = 0.7;

export interface Sweep {
  /** Selects the rows in the list, all of one height. */
  rows: string;
  /** Whether they can be swept over now; always, unless it says. */
  when?: () => boolean;
  /** The row it began at, which may have scrolled out of the list since, and the one it has come to. */
  over: (first: HTMLElement, last: HTMLElement) => void;
  /** It ended: on its rows, or called off. A mouse back on its first row is left to the click. */
  done: (taken: boolean) => void;
}

/** Lets go of the mouse without a click, which it would be where it is back on its first row. */
function releaseUnheard() {
  const over = new AbortController();
  const on = { signal: over.signal, capture: true };
  window.addEventListener("click", (event) => event.stopPropagation(), on);
  // The click comes with the release, if it comes.
  window.addEventListener("pointerup", () => setTimeout(() => over.abort()), on);
  window.addEventListener("pointerdown", () => over.abort(), on);
}

/** Lets the rows of a scrolling list be swept over, for as long as the list is there. */
export function sweepable(list: HTMLElement, sweep: Sweep) {
  // Whether a finger is choosing. Safari heeds only listeners there before the touch began, so
  // these are, and they keep the list from scrolling and the touch from being a click too.
  let held = false;
  const claim = (event: Event) => {
    if (held && event.cancelable) event.preventDefault();
    if (event.type === "touchend") held = false;
  };
  for (const type of ["touchmove", "touchend", "contextmenu"])
    list.addEventListener(type, claim, { passive: false });

  list.addEventListener("pointerdown", (press) => {
    // The last touch's end is not heard where the row it began on is gone.
    held = false;
    const first = (press.target as Element).closest<HTMLElement>(sweep.rows);
    // Control with a press opens a Mac's menu.
    const modified = press.shiftKey || press.ctrlKey;
    if (!first || press.button !== 0 || modified || !press.isPrimary || sweep.when?.() === false) return;
    const finger = press.pointerType === "touch";
    const ended = new AbortController();
    const on = { signal: ended.signal };
    let at = press.clientY;
    let moved = false;
    let last: HTMLElement | undefined;
    let frame = 0;
    let scrolled = list.scrollTop;

    /** The row nearest the pointer, of those in sight. */
    const follow = () => {
      const box = list.getBoundingClientRect();
      const y = Math.min(Math.max(at, box.top + 1), box.bottom - 1);
      const rows = [...list.querySelectorAll<HTMLElement>(sweep.rows)];
      const row = rows.find((one) => one.getBoundingClientRect().bottom > y) ?? rows.at(-1);
      if (!row || row === last || (!last && !finger && row === first)) return;
      last = row;
      sweep.over(first, row);
    };
    const scroll = (since: number) => {
      frame = requestAnimationFrame((now) => {
        const { top, bottom } = list.getBoundingClientRect();
        const past = Math.min(0, at - top - EDGE) + Math.max(0, at - bottom + EDGE);
        if (moved && last && past) {
          const speed = Math.max(-FASTEST, Math.min(FASTEST, past * 0.02));
          list.scrollTop += speed * Math.min(now - since, 50);
        }
        // By that, or by a wheel.
        if (moved && last && list.scrollTop !== scrolled) follow();
        scrolled = list.scrollTop;
        scroll(now);
      });
    };
    const hold = finger
      ? setTimeout(() => {
          held = true;
          follow();
        }, HOLD)
      : undefined;
    const end = (taken: boolean) => {
      clearTimeout(hold);
      cancelAnimationFrame(frame);
      ended.abort();
      if (last) sweep.done(taken && list.isConnected && (finger || last !== first));
    };

    window.addEventListener(
      "pointermove",
      (event) => {
        if (event.pointerId !== press.pointerId) return;
        // Let go where it was not heard, as over a menu of the system's.
        if (!finger && event.buttons === 0) return end(false);
        at = event.clientY;
        const strayed = Math.hypot(event.clientX - press.clientX, at - press.clientY) > STRAY;
        // A finger on its way before it was held is scrolling.
        if (finger && !held) return strayed ? end(false) : undefined;
        moved ||= strayed;
        if (moved) follow();
      },
      on,
    );
    window.addEventListener("pointerup", (event) => event.pointerId === press.pointerId && end(true), on);
    window.addEventListener(
      "pointercancel",
      (event) => event.pointerId === press.pointerId && end(false),
      on,
    );
    window.addEventListener(
      "keydown",
      (event) => {
        if (event.key !== "Escape" || !last) return;
        // Nothing else is closed by it.
        event.preventDefault();
        event.stopImmediatePropagation();
        end(false);
        if (!finger) releaseUnheard();
      },
      { ...on, capture: true },
    );
    scroll(performance.now());
  });
}
