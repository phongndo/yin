//! The tab's title and icon, for telling several reviews apart. A browser cuts a title from its
//! end, so what differs between tabs comes first: what needs the reader, the repository, what of
//! it is under review, and "Yin" last, kept only for tab search and history. Where no title shows
//! (many tabs, a pinned one) the icon's colour names the repository, the same one every run.

import type { Review } from "./lifecycle.ts";

export interface TabFacts {
  review: Review | undefined;
  /** Comments that would be lost with the tab. */
  unsent: number;
  /** The review shown can be read again, the repository having changed. */
  stale: boolean;
  /** Another run of Yin answers now. */
  orphaned: boolean;
}

/** What of the repository is under review, as short as still tells it apart. */
function scopeOf(review: Review): string {
  const { scope, branch, label } = review;
  switch (scope.kind) {
    // "branch vs base", or the branch alone on its base: two tabs of a branch may compare it with
    // different bases. The base comes last, so it is what a narrow tab cuts first.
    case "all":
      return label;
    case "uncommitted":
      return `${branch} ±`;
    case "staged":
      return `${branch} (staged)`;
    // "Commits a–b", "PR #1 title", "MR !1 title": the number or hashes say what it is.
    case "commits":
    case "pr":
      return label.replace(/^(Commits?|PR|MR) /, "");
  }
}

export function tabTitle({ review, unsent, stale, orphaned }: TabFacts): string {
  const marks = [unsent > 0 && `(${unsent})`, orphaned ? "⚠" : stale && "↻"].filter(Boolean);
  // Comments can be written before any review is read: they are still said.
  const name = review ? [review.repository, scopeOf(review)].filter(Boolean).join(" › ") + " —" : "";
  return [...marks, name, "Yin"].filter(Boolean).join(" ");
}

/** The repository's hue, kept out of the red the unsent dot is drawn in. */
export function hueOf(repository: string): number {
  // FNV-1a: the same name gives the same colour in every run.
  let hash = 0x811c9dc5;
  for (const char of repository) hash = Math.imul(hash ^ char.codePointAt(0)!, 0x01000193);
  return 30 + ((hash >>> 0) % 300);
}

/** The favicon's glyph in the repository's colour (with none read yet, favicon.svg's white),
 * with a red dot while comments are unsent. */
export function tabIcon(repository: string | undefined, unsent: boolean): string {
  const fill = repository === undefined ? "#ffffff" : `hsl(${hueOf(repository)} 70% 55%)`;
  const dot = unsent ? `<circle cx="29" cy="11" r="4" fill="#ef4444"/>` : "";
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="7 7 26 26">` +
    `<path d="M23 32a12 12 0 0 1 0-24a6 6 0 0 1 0 12a6 6 0 0 0 0 12z" fill="${fill}"/>` +
    `${dot}</svg>`;
  return `data:image/svg+xml,${encodeURIComponent(svg)}`;
}
