//! Saves something a moment after it last changed, one request at a time, so an older save never
//! lands after a newer one. Where it is, is one value: all saved; a change waiting for its moment;
//! or a save on its way, with what follows it. A change no request carried yet is a fact of that
//! value, never a flag kept beside a timer.

type Timer = ReturnType<typeof setTimeout>;

/** What follows the save on its way: nothing, a change waiting for its moment, or a change to go
 * as soon as it lands. */
type Next =
  | { readonly kind: "nothing" }
  | { readonly kind: "waiting"; readonly timer: Timer }
  | { readonly kind: "queued" };

export type Saving =
  | { readonly kind: "saved" }
  | { readonly kind: "waiting"; readonly timer: Timer }
  | { readonly kind: "sending"; readonly flight: Promise<void>; readonly next: Next };

/**
 * `send` carries everything as it is when it goes (so the last to land is the newest) and never
 * rejects; `keepalive` asks it to outlive the page.
 */
export function createSaver(send: (keepalive: boolean) => Promise<void>, delay: number) {
  let at: Saving = { kind: "saved" };

  /** Sends now. Only when nothing is on its way. */
  function go() {
    const flight = send(false).then(landed, landed);
    at = { kind: "sending", flight, next: { kind: "nothing" } };
  }

  function landed() {
    if (at.kind !== "sending") return;
    const { next } = at;
    if (next.kind === "queued") go();
    else at = next.kind === "waiting" ? { kind: "waiting", timer: next.timer } : { kind: "saved" };
  }

  /** Its moment came. */
  function due() {
    if (at.kind === "waiting") go();
    else if (at.kind === "sending" && at.next.kind === "waiting") at = { ...at, next: { kind: "queued" } };
  }

  /** Something changed: it goes a moment after the last change, once what is on its way lands. */
  function changed() {
    if (at.kind === "sending" && at.next.kind === "queued") return; // It goes with what is queued.
    if (at.kind === "waiting") clearTimeout(at.timer);
    if (at.kind === "sending" && at.next.kind === "waiting") clearTimeout(at.next.timer);
    const timer = setTimeout(due, delay);
    at = at.kind === "sending" ? { ...at, next: { kind: "waiting", timer } } : { kind: "waiting", timer };
  }

  /** Whether a change is not yet carried by any request. */
  const unsent = () => at.kind === "waiting" || (at.kind === "sending" && at.next.kind !== "nothing");

  /** Sends what waits, now, and resolves once every change so far has landed. */
  async function flush() {
    for (;;) {
      if (at.kind === "saved") return;
      if (at.kind === "waiting") {
        clearTimeout(at.timer);
        go();
      } else if (at.next.kind === "waiting") {
        clearTimeout(at.next.timer);
        at = { ...at, next: { kind: "queued" } };
      }
      await (at as Extract<Saving, { kind: "sending" }>).flight;
    }
  }

  /** The page goes: everything not yet landed goes now, in a request that outlives it. One on its
   * way already does not: a browser cancels it with the page. Whichever lands last, the server
   * keeps the newer (each save is numbered). */
  function leave() {
    if (at.kind === "saved") return;
    if (at.kind === "waiting") clearTimeout(at.timer);
    if (at.kind === "sending" && at.next.kind === "waiting") clearTimeout(at.next.timer);
    at = at.kind === "sending" ? { ...at, next: { kind: "nothing" } } : { kind: "saved" };
    void send(true);
  }

  return { changed, flush, leave, unsent, state: () => at };
}
