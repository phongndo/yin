//! Where the page is in its review, as plain data: what the page can do follows from these
//! values, and only `step` moves them.
//!
//! The run says which review the page is about and what became of it: none yet, open, left by a
//! Yin that restarted for another review, being sent, sent. A read is the review being read: one
//! while the old one stays on screen, its comments with it. Beside them, what the server said: the
//! session it runs now, and the repository's version in that run, as the server counts it: the
//! review shown was read at one. Every fact the page acts on is here, taken when it happened,
//! never looked up later.
//!
//! Some combinations can't be built at all. A sent review has no read. Sending cancels the read in
//! flight, so what a click on Finish sent is what was on screen; one that failed is still said,
//! also when the send fails. What is sent is taken at the click, as plain copies, so nothing
//! written after it goes with it, and no later edit changes what was sent or copied. Only a read
//! still current can replace the review, and only one can tell that the review is up to date.

import type { Comment, ReviewResponse } from "../src/protocol.ts";

export type Review = Omit<ReviewResponse, "patch" | "files">;

export type Run =
  | { readonly kind: "starting" }
  | { readonly kind: "open"; readonly review: Review }
  /** Another run of Yin answers now. What is written is about a review that run never read, so
   * it is kept to copy and never sent there, nor carried into what that run reads. */
  | { readonly kind: "orphaned"; readonly review: Review }
  /** `submission`: what goes, as it was at the click. */
  | { readonly kind: "sending"; readonly review: Review; readonly submission: readonly Comment[] }
  /** `sent` is what went, as it was; `copied`, what came too late for it and was copied since. */
  | {
      readonly kind: "sent";
      readonly review: Review;
      readonly sent: readonly Comment[];
      readonly copied: readonly Comment[];
    };

export type Read =
  | { readonly kind: "idle" }
  /** `heard`: the session heard when it began, which its answer replaces unless another was
   * heard since. */
  | { readonly kind: "reading"; readonly turn: number; readonly heard: string | undefined }
  | { readonly kind: "failed"; readonly message: string };

export interface Lifecycle {
  readonly run: Run;
  readonly read: Read;
  /** Counts reads begun, so an answer names the one it belongs to. */
  readonly turn: number;
  /** The session the server last said it runs, once it said one. */
  readonly heard: string | undefined;
  /** The repository's newest version heard of from the session heard, and the one the review shown
   * was read at. A version is of one run: another counts afresh. */
  readonly changes: number;
  readonly seen: number;
}

export type Event =
  | { readonly kind: "read" }
  /** `unsent`: whether the page holds comments not yet sent, which go only to the run they were
   * written for. */
  | { readonly kind: "readDone"; readonly turn: number; readonly review: Review; readonly unsent: boolean }
  | { readonly kind: "readFailed"; readonly turn: number; readonly message: string }
  /** The server said which session it runs: on connecting, and again after it restarted. */
  | { readonly kind: "heard"; readonly session: string }
  /** The repository's version now, when the stream connects and each time it moves. */
  | { readonly kind: "changed"; readonly version: number }
  | { readonly kind: "orphan" }
  /** Finish: `comments` are what is sent, as they are now. */
  | { readonly kind: "send"; readonly comments: readonly Comment[] }
  | { readonly kind: "sent" }
  | { readonly kind: "sendFailed" }
  | { readonly kind: "copied"; readonly comments: readonly Comment[] };

/** The page before its first read. */
export const initial: Lifecycle = {
  run: { kind: "starting" },
  read: { kind: "idle" },
  turn: 0,
  heard: undefined,
  changes: 0,
  seen: 0,
};

const idle: Read = { kind: "idle" };

/** A comment as plain data, never a store's live one: what is kept does not change after. */
export const plain = (comment: Comment): Comment => ({ ...comment, excerpt: [...comment.excerpt] });

/** Where an event takes the page. One that does not apply where it is leaves it as it was, the
 * same value, so a caller can tell. */
export function step(at: Lifecycle, event: Event): Lifecycle {
  const { run, read } = at;
  switch (event.kind) {
    case "read":
      // A review being sent, or sent, is not read again: the review that was sent stays.
      if (run.kind === "sending" || run.kind === "sent") return at;
      return {
        ...at,
        read: { kind: "reading", turn: at.turn + 1, heard: at.heard },
        turn: at.turn + 1,
      };
    case "readDone": {
      if (read.kind !== "reading" || read.turn !== event.turn) return at;
      // What answered is the session now, unless the server has said another since the read began.
      const heard = at.heard === read.heard ? event.review.session : at.heard;
      // The versions heard were of another run's repository.
      const changes = heard === at.heard ? at.changes : 0;
      // Another run answered, and what is written was for this one: it stays, to copy.
      const shown = run.kind === "starting" ? undefined : run.review;
      if (shown && event.unsent && event.review.session !== shown.session)
        return { ...at, run: { kind: "orphaned", review: shown }, read: idle, heard, changes };
      const review = event.review;
      return { ...at, run: { kind: "open", review }, read: idle, heard, changes, seen: review.version };
    }
    case "readFailed":
      if (!isCurrent(at, event.turn)) return at;
      return { ...at, read: { kind: "failed", message: event.message } };
    case "heard":
      if (at.heard === event.session) return at;
      return { ...at, heard: event.session, changes: 0 };
    case "changed":
      if (event.version <= at.changes) return at;
      return { ...at, changes: event.version };
    case "orphan":
      if (run.kind !== "open") return at;
      return { ...at, run: { kind: "orphaned", review: run.review }, read: idle };
    case "send":
      if (run.kind !== "open") return at;
      return {
        ...at,
        run: { kind: "sending", review: run.review, submission: event.comments.map(plain) },
        read: read.kind === "reading" ? idle : read,
      };
    case "sent":
      if (run.kind !== "sending") return at;
      return {
        ...at,
        run: { kind: "sent", review: run.review, sent: run.submission, copied: [] },
        read: idle,
      };
    case "sendFailed":
      if (run.kind !== "sending") return at;
      return { ...at, run: { kind: "open", review: run.review } };
    case "copied":
      if (run.kind !== "sent") return at;
      return { ...at, run: { ...run, copied: [...run.copied, ...event.comments.map(plain)] } };
    default:
      return unreachable(event);
  }
}

/** Whether the read `turn` is the one the page waits for: none other may change it. */
export const isCurrent = (at: Lifecycle, turn: number) => at.read.kind === "reading" && at.read.turn === turn;

/** The review the page is about, if it has read one. */
export const reviewOf = ({ run }: Lifecycle): Review | undefined =>
  run.kind === "starting" ? undefined : run.review;

/** Whether the page waits on a read: its first, or one in place of what it shows. */
export const isReading = ({ run, read }: Lifecycle) =>
  read.kind === "reading" || (run.kind === "starting" && read.kind === "idle");

/** Why the last read failed, or "". */
export const failureOf = ({ read }: Lifecycle) => (read.kind === "failed" ? read.message : "");

/** Whether the repository changed since the review shown was read: by the run that read it. */
export const isStale = (at: Lifecycle) => reviewOf(at)?.session === at.heard && at.changes > at.seen;

/**
 * What the page must do now that the server runs another session, given whether it holds
 * comments not yet sent: leave the review (they stay, to copy) or read the new one. Once what was
 * left is deleted, the new one is read too. Nothing while a read is under way, whose answer
 * decides; and after one failed, the page is still left, but not read again: the reader retries.
 */
export function due(at: Lifecycle, unsent: boolean): "orphan" | "read" | undefined {
  const { run, read, heard } = at;
  if (heard === undefined || read.kind === "reading") return undefined;
  const reads = read.kind === "idle" ? "read" : undefined;
  if (run.kind === "open" && run.review.session !== heard) return unsent ? "orphan" : reads;
  if (run.kind === "orphaned" && !unsent) return reads;
  return undefined;
}

const taken = (comment: Comment, list: readonly Comment[]) =>
  list.some((each) => each.id === comment.id && each.body === comment.body);

/** Of the comments on the page, those a sent review never got and nobody copied, as plain copies:
 * none before it is sent, when all of them are still to send. */
export const lateOf = ({ run }: Lifecycle, comments: readonly Comment[]): Comment[] =>
  run.kind === "sent"
    ? comments.filter((comment) => !taken(comment, run.sent) && !taken(comment, run.copied)).map(plain)
    : [];

function unreachable(value: never): never {
  throw new Error(`Unhandled: ${JSON.stringify(value)}`);
}
