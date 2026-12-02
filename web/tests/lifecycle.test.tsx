// Every place the page can be, against every event: where each one goes. Then long random runs,
// checked against what must always hold.
import { expect, test } from "vitest";
import type { Comment } from "../../src/protocol.ts";
import {
  due,
  initial,
  isCurrent,
  isStale,
  lateOf,
  step,
  type Event,
  type Lifecycle,
  type Read,
  type Review,
  type Run,
} from "../lifecycle.ts";

const review = (session: string, version = 0): Review =>
  ({
    session,
    version,
    scopeKey: session,
    label: session,
    branch: "b",
    repository: "r",
    scope: { kind: "all" },
  }) as Review;
const comment = (id: string, body = id): Comment => ({
  id,
  file: "",
  side: "additions",
  start: 0,
  end: 0,
  body,
  excerpt: [],
});
const old = review("old");
const fresh = review("new");

const runs: Record<string, Run> = {
  starting: { kind: "starting" },
  open: { kind: "open", review: old },
  orphaned: { kind: "orphaned", review: old },
  sending: { kind: "sending", review: old, submission: [comment("a")] },
  sent: { kind: "sent", review: old, sent: [comment("a")], copied: [] },
};
const reads: Record<string, Read> = {
  idle: { kind: "idle" },
  reading: { kind: "reading", turn: 3, heard: "old" },
  failed: { kind: "failed", message: "no" },
};
// Every place the page can get to: a review being sent, or sent, is never read, and one sent
// keeps no failure of a read before it either.
const places = Object.entries(runs).flatMap(([run, value]) =>
  Object.entries(reads)
    .filter(
      ([read]) =>
        read === "idle" || (read === "failed" && run === "sending") || (run !== "sending" && run !== "sent"),
    )
    .map(
      ([read, readValue]) =>
        [
          `${run}/${read}`,
          { ...initial, run: value, read: readValue, turn: 3, heard: "old" } satisfies Lifecycle,
        ] as const,
    ),
);
const events: Record<string, Event> = {
  read: { kind: "read" },
  "readDone current": { kind: "readDone", turn: 3, review: fresh, unsent: false },
  "readDone current, unsent": { kind: "readDone", turn: 3, review: fresh, unsent: true },
  "readDone stale": { kind: "readDone", turn: 2, review: fresh, unsent: false },
  "readFailed current": { kind: "readFailed", turn: 3, message: "gone" },
  "readFailed stale": { kind: "readFailed", turn: 2, message: "gone" },
  "heard same": { kind: "heard", session: "old" },
  "heard another": { kind: "heard", session: "new" },
  changed: { kind: "changed", version: 1 },
  orphan: { kind: "orphan" },
  send: { kind: "send", comments: [comment("a")] },
  sent: { kind: "sent" },
  sendFailed: { kind: "sendFailed" },
  copied: { kind: "copied", comments: [comment("b")] },
};

const where = (at: Lifecycle) => `${at.run.kind}/${at.read.kind}`;
// Where each event takes each place; "-" leaves it as it was, the same value. What the server
// says (another session, a change) is noted wherever the page is, and moves neither run nor read.
const noted = ["heard another", "changed"];
const table: Record<string, Record<string, string>> = {
  "starting/idle": { read: "starting/reading" },
  "starting/reading": {
    read: "starting/reading",
    "readDone current": "open/idle",
    // With no review read, comments were written on none: the first one read is theirs.
    "readDone current, unsent": "open/idle",
    "readFailed current": "starting/failed",
  },
  "starting/failed": { read: "starting/reading" },
  "open/idle": { read: "open/reading", orphan: "orphaned/idle", send: "sending/idle" },
  "open/reading": {
    read: "open/reading",
    "readDone current": "open/idle",
    // Another run answered, and comments for this one are unsent: they stay, to copy.
    "readDone current, unsent": "orphaned/idle",
    "readFailed current": "open/failed",
    orphan: "orphaned/idle",
    send: "sending/idle",
  },
  // Sending keeps the failure in sight, and so does a send that fails.
  "open/failed": { read: "open/reading", orphan: "orphaned/idle", send: "sending/failed" },
  "orphaned/idle": { read: "orphaned/reading" },
  "orphaned/reading": {
    read: "orphaned/reading",
    "readDone current": "open/idle",
    // Read again while still holding what was written: still left, and the read is over.
    "readDone current, unsent": "orphaned/idle",
    "readFailed current": "orphaned/failed",
  },
  "orphaned/failed": { read: "orphaned/reading" },
  "sending/idle": { sent: "sent/idle", sendFailed: "open/idle" },
  "sending/failed": { sent: "sent/idle", sendFailed: "open/failed" },
  "sent/idle": { copied: "sent/idle" },
};

test("every event, from every place the page can be, goes where the table says", () => {
  expect(places.map(([name]) => name).sort()).toEqual(Object.keys(table).sort());
  for (const [name, at] of places)
    for (const [eventName, event] of Object.entries(events)) {
      const next = step(at, event);
      const expected = table[name]![eventName] ?? (noted.includes(eventName) ? name : "-");
      if (expected === "-") expect(next, `${name} + ${eventName}`).toBe(at);
      else expect(where(next), `${name} + ${eventName}`).toBe(expected);
    }
});

test("a read begun is the only one whose answer counts, and a newer one supersedes it", () => {
  const first = step(initial, { kind: "read" });
  const second = step(first, { kind: "read" });
  expect(isCurrent(second, first.turn)).toBe(false);
  expect(step(second, { kind: "readDone", turn: first.turn, review: old, unsent: false })).toBe(second);
  const done = step(second, { kind: "readDone", turn: second.turn, review: fresh, unsent: false });
  expect(done.run).toEqual({ kind: "open", review: fresh });
});

const opened = (on = old) =>
  step(step(initial, { kind: "read" }), { kind: "readDone", turn: 1, review: on, unsent: false });

test("what is sent is what was written at the click, and nothing changes it after", () => {
  const written = [comment("a"), comment("b")];
  const sending = step(opened(), { kind: "send", comments: written });
  // Changed while it is on its way, as a store's live comments change.
  written[0]!.body = "rewritten";
  written[1]!.excerpt.push("line");
  written.push(comment("c"));
  const sent = step(sending, { kind: "sent" });
  expect(sent.run.kind === "sent" && sent.run.sent).toEqual([comment("a"), comment("b")]);
  expect(lateOf(sent, written).map((each) => each.id)).toEqual(["a", "c"]);
});

test("what came too late for a sent review is what it lacks, until copied as it was", () => {
  const sent = step(step(opened(), { kind: "send", comments: [comment("a"), comment("b")] }), {
    kind: "sent",
  });
  // Before it is sent, nothing is late: all of it is still to send.
  expect(lateOf(opened(), [comment("x")])).toEqual([]);
  const now = [comment("a"), comment("b", "edited"), comment("c")];
  const late = lateOf(sent, now);
  expect(late.map((each) => each.id)).toEqual(["b", "c"]);
  const copied = step(sent, { kind: "copied", comments: late });
  expect(lateOf(copied, now)).toEqual([]);
  // Edited after it was copied: what was copied is not what it says now.
  now[2]!.body = "changed since";
  expect(lateOf(copied, now).map((each) => each.id)).toEqual(["c"]);
});

test("a review is current only while the repository is at the version it was read at", () => {
  let at = opened();
  expect(isStale(at)).toBe(false);
  // The version now, said again on connecting: no change.
  expect(step(at, { kind: "changed", version: 0 })).toBe(at);
  at = step(at, { kind: "changed", version: 1 });
  expect(isStale(at)).toBe(true);
  // Heard again, or an older one late: nothing new.
  expect(step(at, { kind: "changed", version: 1 })).toBe(at);
  expect(step(at, { kind: "changed", version: 0 })).toBe(at);
  // A read the page may not make (Finish is on its way) leaves it outdated.
  const sending = step(at, { kind: "send", comments: [] });
  expect(step(sending, { kind: "read" })).toBe(sending);
  at = step(sending, { kind: "sendFailed" });
  expect(isStale(at)).toBe(true);
  // A change while it is read: the read is current with the version it was read at, not after.
  at = step(at, { kind: "read" });
  at = step(at, { kind: "changed", version: 2 });
  at = step(at, { kind: "readDone", turn: at.turn, review: review("old", 1), unsent: false });
  expect(isStale(at)).toBe(true);
  at = step(at, { kind: "read" });
  at = step(at, { kind: "readDone", turn: at.turn, review: review("old", 2), unsent: false });
  expect(isStale(at)).toBe(false);
  // A change heard only once the stream is back, as a newer version: outdated all the same.
  at = step(at, { kind: "changed", version: 4 });
  expect(isStale(at)).toBe(true);
  // Another run counts its versions afresh, and they say nothing of the review this one read.
  at = step(at, { kind: "heard", session: "new" });
  expect(at.changes).toBe(0);
  at = step(at, { kind: "changed", version: 9 });
  expect(isStale(at)).toBe(false);
  // Its own read, answering before its stream said it runs, starts its count afresh too.
  let read = step(step(opened(), { kind: "changed", version: 3 }), { kind: "read" });
  read = step(read, { kind: "readDone", turn: read.turn, review: review("new", 1), unsent: false });
  expect([read.heard, read.changes, isStale(read)]).toEqual(["new", 0, false]);
});

test("another session heard while Finish is on its way is acted on once it fails", () => {
  let at = step(opened(), { kind: "heard", session: "old" });
  at = step(at, { kind: "send", comments: [comment("a")] });
  at = step(at, { kind: "heard", session: "new" });
  // While it is sent, nothing is left or read.
  expect(due(at, true)).toBe(undefined);
  at = step(at, { kind: "sendFailed" });
  // What was written stays, to copy, rather than going to a run that never read its review.
  expect(due(at, true)).toBe("orphan");
  at = step(at, { kind: "orphan" });
  expect(due(at, true)).toBe(undefined);
  // Deleted: the new run is read.
  expect(due(at, false)).toBe("read");
  at = step(at, { kind: "read" });
  expect(due(at, false)).toBe(undefined);
  at = step(at, { kind: "readDone", turn: at.turn, review: fresh, unsent: false });
  expect(at.run).toEqual({ kind: "open", review: fresh });
  expect(due(at, false)).toBe(undefined);
});

test("another session heard after a read failed still leaves the review, and reads nothing", () => {
  let at = step(opened(), { kind: "heard", session: "old" });
  at = step(at, { kind: "read" });
  at = step(at, { kind: "readFailed", turn: at.turn, message: "Yin stopped." });
  at = step(at, { kind: "heard", session: "new" });
  // What was written was for the old run: it stays, to copy, never sent to the new one.
  expect(due(at, true)).toBe("orphan");
  // Nothing written: the reader retries, and the page reads nothing of its own.
  expect(due(at, false)).toBe(undefined);
});

test("a read's answer says which session runs now, unless the server said another during it", () => {
  // The stream said "old"; the read made for it was answered by "new", which runs now.
  let at = step(opened(), { kind: "heard", session: "old" });
  at = step(at, { kind: "read" });
  at = step(at, { kind: "readDone", turn: at.turn, review: fresh, unsent: false });
  expect(at.heard).toBe("new");
  expect(due(at, false)).toBe(undefined);
  // Said during the read, the newer word stands, and the page reads again for it.
  at = step(at, { kind: "read" });
  at = step(at, { kind: "heard", session: "third" });
  at = step(at, { kind: "readDone", turn: at.turn, review: fresh, unsent: false });
  expect(at.heard).toBe("third");
  expect(due(at, false)).toBe("read");
});

test("whatever happens, in any order, what must hold holds", () => {
  // A seeded generator, so a failure is the same run every time.
  let seed = 7;
  const random = () => (seed = (seed * 1_103_515_245 + 12_345) % 2 ** 31) / 2 ** 31;
  const reviews = [old, review("new", 1), review("third", 2), review("old", 3)];
  const anyEvent = (at: Lifecycle): Event => {
    const turn = at.turn - Math.floor(random() * 2); // Now and then an answer to an older read.
    const pick = Math.floor(random() * 10);
    const one = reviews[Math.floor(random() * reviews.length)]!;
    const some = [comment(String(Math.floor(random() * 4)))];
    return (
      [
        { kind: "read" },
        { kind: "readDone", turn, review: one, unsent: random() < 0.5 },
        { kind: "readFailed", turn, message: "x" },
        { kind: "orphan" },
        { kind: "send", comments: some },
        { kind: "sent" },
        { kind: "sendFailed" },
        { kind: "copied", comments: some },
        { kind: "heard", session: one.session },
        { kind: "changed", version: Math.floor(random() * 5) },
      ] as const
    )[pick]!;
  };
  for (let run = 0; run < 2000; run++) {
    let at = initial;
    // The review a send began with, which nothing replaces until the send ends, and what it sent.
    let sending: Review | undefined;
    let submitted: readonly Comment[] | undefined;
    let wasSent = false;
    for (let move = 0; move < 40; move++) {
      const event = anyEvent(at);
      const next = step(at, event);
      // Reads count up, and never down; so do a run's versions, which another run counts afresh.
      expect(next.turn).toBeGreaterThanOrEqual(at.turn);
      if (next.heard === at.heard) expect(next.changes).toBeGreaterThanOrEqual(at.changes);
      else expect(next.changes).toBe(0);
      // A review being sent, or sent, is never read; a read that failed before is still said
      // while it is sent, and after it fails to be.
      if (next.run.kind === "sending" || next.run.kind === "sent") expect(next.read.kind).not.toBe("reading");
      if (next.run.kind === "sent") expect(next.read.kind).toBe("idle");
      if (event.kind === "send" && at.read.kind === "failed") expect(next.read).toBe(at.read);
      // Sent is the end.
      if (wasSent) expect(next.run.kind).toBe("sent");
      // What is sent is the review the send began with, and what was written at the click.
      if (next.run.kind === "sending" && at.run.kind === "open" && event.kind === "send") {
        sending = at.run.review;
        submitted = event.comments.map((each) => ({ ...each }));
      }
      if (next.run.kind === "sending" || next.run.kind === "sent") expect(next.run.review).toBe(sending);
      if (next.run.kind === "sent") expect(next.run.sent).toEqual(submitted);
      // Only the read waited for changes what the page shows, and its answer, whatever it is,
      // ends it: the page never waits on a read that was answered.
      if (event.kind === "readDone" && !isCurrent(at, event.turn)) expect(next).toBe(at);
      if ((event.kind === "readDone" || event.kind === "readFailed") && isCurrent(at, event.turn))
        expect(next.read.kind).not.toBe("reading");
      // Outdated exactly when the run that read what is shown has a newer version than it was
      // read at.
      if (next.run.kind === "open") {
        const shown = next.run.review;
        expect(isStale(next)).toBe(shown.session === next.heard && next.changes > shown.version);
      }
      // Nothing is due while a read is under way, or while the review is sent; after a read
      // failed, the page may be left, but it reads nothing of its own.
      for (const unsent of [true, false]) {
        const action = due(next, unsent);
        if (next.read.kind === "reading" || next.run.kind === "sending" || next.run.kind === "sent")
          expect(action).toBe(undefined);
        if (next.read.kind === "failed") expect(action).not.toBe("read");
        // What is due takes the page somewhere: acting on it never leaves it due again.
        if (action === "orphan") expect(due(step(next, { kind: "orphan" }), unsent)).toBe(undefined);
        if (action === "read") expect(due(step(next, { kind: "read" }), unsent)).toBe(undefined);
      }
      // Comments unsent for one review never become another's.
      if (
        event.kind === "readDone" &&
        event.unsent &&
        isCurrent(at, event.turn) &&
        at.run.kind !== "starting"
      )
        expect(next.run.kind === "open" ? next.run.review.session : at.run.review.session).toBe(
          event.review.session === at.run.review.session ? event.review.session : at.run.review.session,
        );
      wasSent = next.run.kind === "sent";
      at = next;
    }
  }
});
