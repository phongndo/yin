//! What the reviewer narrows the review to: Git statuses and kinds left out, only unviewed or
//! commented files, and a name. The tree and the diff both show what is left, in one order.

import type { FileDiffMetadata } from "@pierre/diffs";
import { createMemo, createSignal, type Accessor } from "solid-js";
import type { Comment } from "../src/protocol.ts";
import {
  kindOf,
  kindOfPath,
  kinds,
  matchesName,
  mergePaths,
  sortPaths,
  statusOf,
  type Kind,
  type Status,
} from "./files.ts";
import { preferences } from "./settings.ts";

export function createFilters(deps: {
  files: Accessor<FileDiffMetadata[]>;
  comments: () => readonly Comment[];
  isViewed: (name: string) => boolean;
  /** Every file the review leaves alone, once read. */
  catalog: Accessor<readonly string[] | Error | undefined>;
}) {
  const { files } = deps;
  /** Kinds and Git statuses the reviewer filtered out of the tree and the diff. */
  const [hiddenStatuses, setHiddenStatuses] = createSignal<ReadonlySet<Status>>(new Set());
  const [hiddenKinds, setHiddenKinds] = createSignal<ReadonlySet<Kind>>(new Set());
  /** Narrow the files to those not yet viewed, or those with comments. */
  const [onlyUnviewed, setOnlyUnviewed] = createSignal(false);
  const [onlyCommented, setOnlyCommented] = createSignal(false);
  /** Narrows the tree and what scrolls by name; the sidebar's search and the palette's # share it. */
  const [nameQuery, setNameQuery] = createSignal("");
  /** Whether the tree holds the whole repository, not only what changed. */
  const [showUnchanged, setShowUnchanged] = createSignal(false);

  const clearFilter = () => {
    setHiddenStatuses(new Set<Status>());
    setHiddenKinds(new Set<Kind>());
    setOnlyUnviewed(false);
    setOnlyCommented(false);
    setNameQuery("");
  };
  const isFiltered = () =>
    hiddenStatuses().size > 0 ||
    hiddenKinds().size > 0 ||
    onlyUnviewed() ||
    onlyCommented() ||
    nameQuery().trim() !== "";

  /** The files commented on, while only those are shown. */
  const commentedFiles = createMemo(() =>
    onlyCommented() ? new Set(deps.comments().map((comment) => comment.file)) : undefined,
  );
  /** The files in the order the tree and diff show them: by kind when grouped, each kind by path. */
  const sortedFiles = createMemo((): FileDiffMetadata[] =>
    preferences.settings.groupByKind
      ? files().toSorted((a, b) => kinds.indexOf(kindOf(a)) - kinds.indexOf(kindOf(b)))
      : files(),
  );
  const visibleFiles = createMemo((): FileDiffMetadata[] => {
    const statuses = hiddenStatuses();
    const hidden = hiddenKinds();
    const unviewed = onlyUnviewed();
    const commented = commentedFiles();
    const query = nameQuery();
    if (!statuses.size && !hidden.size && !unviewed && !commented && !query.trim()) return sortedFiles();
    return sortedFiles().filter(
      (file) =>
        !statuses.has(statusOf(file)) &&
        !hidden.has(kindOf(file)) &&
        (!unviewed || !deps.isViewed(file.name)) &&
        (!commented || commented.has(file.name)) &&
        matchesName(file.name, query),
    );
  });
  /** The catalog in the tree's order, sorted once as it comes rather than at every keystroke. */
  const sortedCatalog = createMemo((): string[] | undefined => {
    const all = deps.catalog();
    return Array.isArray(all) ? sortPaths(all) : undefined;
  });
  /** Every path the change names, before or after, which the catalog's own entry must not repeat. */
  const changedPaths = createMemo(
    () => new Set(files().flatMap((file) => [file.name, file.prevName ?? file.name])),
  );
  /**
   * The files the tree lists, in its order: what the filters leave of the change and, exploring,
   * of the files it leaves alone. Browsing scrolls through these.
   */
  const treePaths = createMemo((): string[] => {
    // The catalog is sorted only once the tree shows it: the palette reads it for its own list.
    const all = showUnchanged() ? sortedCatalog() : undefined;
    if (!all) return visibleFiles().map((file) => file.name);
    // The changed files in path order (files() is), so the two lists merge without a sort.
    const shown = new Set(visibleFiles());
    const changed = files().flatMap((file) => (shown.has(file) ? [file.name] : []));
    const known = changedPaths();
    const hidden = hiddenKinds();
    const query = nameQuery();
    const commented = commentedFiles();
    const rest = all.filter(
      (path) =>
        !known.has(path) &&
        !hidden.has(kindOfPath(path)) &&
        matchesName(path, query) &&
        (!commented || commented.has(path)),
    );
    return mergePaths(changed, rest);
  });

  return {
    hiddenStatuses,
    setHiddenStatuses,
    hiddenKinds,
    setHiddenKinds,
    onlyUnviewed,
    setOnlyUnviewed,
    onlyCommented,
    setOnlyCommented,
    nameQuery,
    setNameQuery,
    showUnchanged,
    setShowUnchanged,
    clearFilter,
    isFiltered,
    sortedFiles,
    visibleFiles,
    treePaths,
  };
}
