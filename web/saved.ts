//! What a tab keeps of a run over a reload: its comments, what was viewed, where it was browsing,
//! and what it had under review. Kept in session storage, so it belongs to one tab and one run of
//! Yin.

import type { Comment } from "../src/protocol.ts";

/** What the tab remembers of a run. */
export interface Saved {
  comments: Comment[];
  viewed: Record<string, string>;
  /** The file browsing started from, in place of the review; read again on a reload. */
  browsing?: string;
  /** Whether the tree held the whole repository. */
  exploring?: boolean;
}
export const savedKey = (session: string) => `yin:${session}`;

/** Where the query for what is under review is kept. Under a name of its own, as index.html asks
 * with it before anything says which run answers; it names its run, and another ignores it. */
const scopeKey = "yin-scope";

/** The query that reads again what the tab had under review, or "". */
export function keptScope(): string {
  try {
    return sessionStorage.getItem(scopeKey) ?? "";
  } catch {
    return "";
  }
}

/** Reads what this tab wrote in this run, and forgets any other run served from the same address. */
export function readSaved(session: string): Saved | undefined {
  const key = savedKey(session);
  try {
    for (const other of Object.keys(sessionStorage))
      if (other.startsWith(savedKey("")) && other !== key) sessionStorage.removeItem(other);
    return JSON.parse(sessionStorage.getItem(key) ?? "null") ?? undefined;
  } catch {
    return undefined;
  }
}

/** Keeps what the tab has of a run, and the query for what it has under review; when storage is
 * full or off, a reload starts empty. */
export function writeSaved(session: string, saved: Saved, scope: URLSearchParams) {
  try {
    sessionStorage.setItem(scopeKey, `?${new URLSearchParams([...scope, ["session", session]])}`);
    sessionStorage.setItem(savedKey(session), JSON.stringify(saved));
  } catch {
    // Nothing to do: the page goes on without it.
  }
}

/** Forgets a run once its comments are sent. */
export function forgetSaved(session: string) {
  try {
    sessionStorage.removeItem(scopeKey);
    sessionStorage.removeItem(savedKey(session));
  } catch {
    // The server already has the feedback, even when tab storage is unavailable.
  }
}
