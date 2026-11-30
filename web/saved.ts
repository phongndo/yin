//! What a tab keeps of a run over a reload: its comments, what was viewed, and where it was
//! browsing. Kept in session storage, so it belongs to one tab and one run of Yin.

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

/** Keeps what the tab has of a run; when storage is full or off, a reload starts empty. */
export function writeSaved(session: string, saved: Saved) {
  try {
    sessionStorage.setItem(savedKey(session), JSON.stringify(saved));
  } catch {
    // Nothing to do: the page goes on without it.
  }
}

/** Forgets a run's comments once they are sent. */
export function forgetSaved(session: string) {
  try {
    sessionStorage.removeItem(savedKey(session));
  } catch {
    // The server already has the feedback, even when tab storage is unavailable.
  }
}
