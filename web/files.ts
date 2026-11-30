//! What the page knows of a file without any state: its status and kind, its changes, the
//! lines a comment quotes, and the tree's order. The parsed diffs these read never change in
//! place, so what is worked out from one is kept by it.

import { hydratePartialDiff, type FileDiffMetadata } from "@pierre/diffs";
import { createSignal } from "solid-js";
import type { ChangedPaths, Comment, Side } from "../src/protocol.ts";

/** What a comment is about, as `Comment` says it. */
export interface Target {
  file: string;
  side: Side;
  start: number;
  end: number;
  /** Set when editing an existing comment. */
  id?: string;
}

export const wholeFile = (file: string): Target => ({ file, side: "additions", start: 0, end: 0 });
export const globalTarget = wholeFile("");

/** A file the change leaves alone, read whole to browse. */
export interface OpenedFile {
  name: string;
  contents: string;
  lines: string[];
}

export type Status = "added" | "modified" | "deleted" | "renamed";
export const statuses: readonly Status[] = ["added", "modified", "deleted", "renamed"];
export const statusOf = (file: FileDiffMetadata): Status =>
  file.type === "new"
    ? "added"
    : file.type === "deleted"
      ? "deleted"
      : file.type === "change"
        ? "modified"
        : "renamed";

export type Kind = "code" | "tests" | "generated" | "docs";
/** In the order the grouped tree and diff show them. */
export const kinds: readonly Kind[] = ["code", "tests", "docs", "generated"];
const testPath =
  /(^|\/)(tests?|__tests__|spec|specs|e2e)\/|[._-](test|spec)\.[^/]+$|(^|\/)test_[^/]+$|_test\.[^/]+$/i;
const docPath =
  /(^|\/)docs?\/|\.(md|mdx|markdown|rst|txt|adoc)$|(^|\/)(README|CHANGELOG|LICENSE|NOTICE)[^/]*$/i;
/** Files a tool writes: lockfiles, minified code, source maps and snapshots. */
const generated =
  /(^|\/)(pnpm-lock\.yaml|package-lock\.json|yarn\.lock|bun\.lockb?|Cargo\.lock|flake\.lock|go\.sum|poetry\.lock|uv\.lock|Gemfile\.lock|composer\.lock|[^/]*\.min\.(js|css)|[^/]*\.map|[^/]*\.snap)$/;
const generatedPath = /\.gen\.[^/]+$|(^|\/)(dist|vendor|__generated__)\//;
export const kindOfPath = (path: string): Kind =>
  generated.test(path) || generatedPath.test(path)
    ? "generated"
    : testPath.test(path)
      ? "tests"
      : docPath.test(path)
        ? "docs"
        : "code";
export const kindOf = (file: FileDiffMetadata): Kind => kindOfPath(file.name);

const largeLines = 1500;

/** Very large diffs open folded, and generated files too unless the reviewer turned that off. */
export const opensCollapsed = (file: FileDiffMetadata, foldGenerated = true) =>
  (foldGenerated && kindOf(file) === "generated") || shownLines(file) > largeLines;

/** The lines a diff shows before anything is expanded; its unifiedLineCount counts what is hidden too. */
const shownLines = (file: FileDiffMetadata) =>
  file.hunks.reduce((sum, hunk) => sum + hunk.unifiedLineCount, 0);

export const stats = (file: FileDiffMetadata) => {
  let additions = 0;
  let deletions = 0;
  for (const hunk of file.hunks) {
    additions += hunk.additionLines;
    deletions += hunk.deletionLines;
  }
  return { additions, deletions };
};

/** Fingerprints by parsed file, which never changes in place: filtering on Viewed asks again often. */
const fingerprints = new WeakMap<FileDiffMetadata, string>();

/** Names a file's changes, so a viewed mark lasts only as long as they do. */
export function fingerprint(file: FileDiffMetadata): string {
  const known = fingerprints.get(file);
  if (known !== undefined) return known;
  let hash = 5381;
  const add = (text: string) => {
    for (let index = 0; index < text.length; index++) hash = ((hash * 33) ^ text.charCodeAt(index)) | 0;
  };
  add(`${file.type} ${file.prevName ?? ""}`);
  if (!file.hunks.length) add(`${file.prevObjectId ?? ""}:${file.newObjectId ?? ""}`);
  // An added file has only its new mode.
  if (file.prevMode || file.mode) add(`${file.prevMode ?? ""}:${file.mode ?? ""}`);
  for (const hunk of file.hunks)
    for (const part of hunk.hunkContent)
      if (part.type === "change") {
        for (let index = 0; index < part.deletions; index++)
          add(`-${file.deletionLines[part.deletionLineIndex + index]}`);
        for (let index = 0; index < part.additions; index++)
          add(`+${file.additionLines[part.additionLineIndex + index]}`);
      }
  fingerprints.set(file, String(hash));
  return String(hash);
}

/** A run of changed lines, as the diff selects it. */
export interface Change {
  file: string;
  side: Side;
  start: number;
  end: number;
}

/**
 * A parsed file named as Git recorded it. A parser reads a binary file's name from its header line,
 * which a name holding " and b/" splits more than one way; Git's record of the change does not.
 */
export function withRecordedPaths(file: FileDiffMetadata, paths: ChangedPaths): FileDiffMetadata {
  const name = paths.new ?? paths.old;
  const prevName = paths.old && paths.new && paths.old !== paths.new ? paths.old : undefined;
  if (name && (file.name !== name || file.prevName !== prevName)) {
    file.name = name;
    file.prevName = prevName;
  }
  return file;
}

/** The context Git gives around a change (cli/src/git.rs, `--unified=3`; GitHub's diffs the same). */
const CONTEXT_LINES = 3;

/**
 * Marks what a diff already knows of its files' ends. One whose last hunk ends on fewer context
 * lines than Git gives (which only the end of the file cuts short) offers nothing more below it;
 * one whose hunks also run unbroken from the first line holds both files whole, and is complete.
 * A last hunk ending on a full three lines may or may not be the end, and stays partial.
 */
export function completeWhole(file: FileDiffMetadata): FileDiffMetadata {
  if (!file.isPartial || (file.type !== "change" && file.type !== "rename-changed") || !file.hunks.length)
    return file;
  // The last hunk reaches the end of the file when Git had fewer lines after it to give, or the
  // file ends without a newline there: nothing more to offer below it (patches/@pierre…diffs).
  const lastHunk = file.hunks.at(-1)!;
  const tail = lastHunk.hunkContent.at(-1);
  const endsHere =
    tail?.type !== "context" ||
    tail.lines < CONTEXT_LINES ||
    lastHunk.noEOFCRAdditions ||
    lastHunk.noEOFCRDeletions;
  if (endsHere) (file as FileDiffMetadata & { endsAtLastHunk?: boolean }).endsAtLastHunk = true;
  let nextOld = 1;
  let nextNew = 1;
  for (const hunk of file.hunks) {
    if (hunk.deletionStart !== nextOld || hunk.additionStart !== nextNew) return file;
    nextOld += hunk.deletionCount;
    nextNew += hunk.additionCount;
  }
  if (!endsHere) return file;
  return hydratePartialDiff("merge", file, {
    oldFile: { name: file.prevName ?? file.name, contents: file.deletionLines.join("") },
    newFile: { name: file.name, contents: file.additionLines.join("") },
  });
}

/** Every run of changed lines in a file, in order; a replaced run is its new side. */
export function changesOf(file: FileDiffMetadata): Change[] {
  return file.hunks.flatMap((hunk) =>
    hunk.hunkContent.flatMap((part) => {
      if (part.type !== "change") return [];
      const side = part.additions ? "additions" : "deletions";
      const start =
        side === "additions"
          ? hunk.additionStart + part.additionLineIndex - hunk.additionLineIndex
          : hunk.deletionStart + part.deletionLineIndex - hunk.deletionLineIndex;
      return [{ file: file.name, side, start, end: start + part[side] - 1 }];
    }),
  );
}

/** The whole text of files whose hidden context was expanded, by name. */
export const expanded = new Map<string, Record<Side, string[]>>();
/** Moves whenever `expanded` does, so what reads it (a comment's place, whether it moved) follows. */
const [expandedTurn, setExpandedTurn] = createSignal(0);
export { expandedTurn };
export const rememberFile = (name: string, oldText: string, newText: string) => {
  expanded.set(name, { deletions: oldText.split("\n"), additions: newText.split("\n") });
  setExpandedTurn((turn) => turn + 1);
};
export const forgetExpanded = () => {
  expanded.clear();
  setExpandedTurn((turn) => turn + 1);
};

/** Whether the diff can show these lines: in its hunks, or in a file whose whole text was read. */
export function canShow(file: FileDiffMetadata, side: Side, start: number, end: number): boolean {
  expandedTurn();
  if (expanded.has(file.name)) return true;
  for (let line = start; line <= end; line++) if (lineIndex(file, side, line) === undefined) return false;
  return true;
}

/** Where a side's line sits in the parsed file, or undefined when the diff does not show it. */
function lineIndex(file: FileDiffMetadata, side: Side, line: number): number | undefined {
  for (const hunk of file.hunks) {
    const first = side === "additions" ? hunk.additionStart : hunk.deletionStart;
    const count = side === "additions" ? hunk.additionCount : hunk.deletionCount;
    if (line >= first && line < first + count)
      return (side === "additions" ? hunk.additionLineIndex : hunk.deletionLineIndex) + line - first;
  }
  return undefined;
}

/** The commented lines, read from the diff so the agent sees what the reviewer saw. */
export function excerpt(file: FileDiffMetadata, side: Side, start: number, end: number): string[] {
  expandedTurn();
  const lines = side === "additions" ? file.additionLines : file.deletionLines;
  const out: string[] = [];
  for (let line = start; line <= end; line++) {
    const index = lineIndex(file, side, line);
    const text = index === undefined ? expanded.get(file.name)?.[side][line - 1] : lines[index];
    if (text !== undefined) out.push(text.replace(/\r?\n$/, ""));
  }
  return out;
}

/** Whether a comment's lines still read in the diff on screen as when it was written, so it can be drawn there. */
export function isShown(
  file: FileDiffMetadata | undefined,
  comment: Pick<Comment, "side" | "start" | "end" | "excerpt">,
) {
  if (!file) return false;
  const now = excerpt(file, comment.side, comment.start, comment.end);
  return now.length > 0 && now.join("\n") === comment.excerpt.join("\n");
}

/** The commented lines of a file shown whole. */
export const linesOf = (file: OpenedFile, start: number, end: number) =>
  file.lines.slice(start - 1, end).map((line) => line.replace(/\r$/, ""));

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
/** Folders before files at each level, then by name: the order the file tree shows. */
export const comparePaths = (a: string, b: string) => compareParts(a.split("/"), b.split("/"));
function compareParts(left: readonly string[], right: readonly string[]): number {
  for (let index = 0; ; index++) {
    const leftIsDir = index < left.length - 1;
    const rightIsDir = index < right.length - 1;
    if (leftIsDir !== rightIsDir) return leftIsDir ? -1 : 1;
    const order = collator.compare(left[index] ?? "", right[index] ?? "");
    if (order || !leftIsDir) return order;
  }
}
/** Things with paths in the tree's order, each path split once rather than at every comparison. */
function sortByPath<T>(items: readonly T[], path: (item: T) => string): T[] {
  return items
    .map((item) => ({ item, parts: path(item).split("/") }))
    .sort((a, b) => compareParts(a.parts, b.parts))
    .map(({ item }) => item);
}
export const sortPaths = (paths: readonly string[]) => sortByPath(paths, (path) => path);
export const sortFiles = (files: readonly FileDiffMetadata[]) => sortByPath(files, (file) => file.name);
/** Two lists already in the tree's order, as one in that order. */
export function mergePaths(a: readonly string[], b: readonly string[]): string[] {
  const out: string[] = [];
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) out.push(comparePaths(a[i]!, b[j]!) <= 0 ? a[i++]! : b[j++]!);
  while (i < a.length) out.push(a[i++]!);
  while (j < b.length) out.push(b[j++]!);
  return out;
}

/** Whether a path has every word of a name filter in it, in any case. */
export function matchesName(path: string, query: string): boolean {
  const lower = path.toLowerCase();
  return query
    .toLowerCase()
    .split(/\s+/)
    .every((word) => lower.includes(word));
}

/** Global comments are about the whole change: no file and no lines. */
export const isGlobal = (comment: Pick<Comment, "file">) => comment.file === "";
/** A comment about lines, rather than a whole file or change. */
export const hasLines = (comment: Pick<Comment, "start">) => comment.start > 0;

// randomUUID exists only on secure pages (HTTPS, localhost); a remote review
// over plain HTTP on the tailnet has getRandomValues only.
export const newId = () =>
  Array.from(crypto.getRandomValues(new Uint8Array(4)), (byte) => byte.toString(16).padStart(2, "0")).join(
    "",
  );
