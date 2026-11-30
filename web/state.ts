//! The review's state: one Solid store for what the reviewer writes, and a plain
//! signal for the parsed diff. It belongs to one run of Yin: the tab keeps it
//! over a reload, and no other review sees it. The parts live in their own modules:
//! filtering.ts, browsing.ts and comments.ts; files.ts has what needs no state.

import { parsePatchFiles, type FileDiffMetadata } from "@pierre/diffs";
import { createEffect, createMemo, createRoot, createSignal, createStore, flush, snapshot } from "solid-js";
import type { Comment, ReviewResponse, Scope } from "../src/protocol.ts";
import { loadReview, submit } from "./api.ts";
import { createBrowsing } from "./browsing.ts";
import { createComments } from "./comments.ts";
import {
  completeWhole,
  expanded,
  forgetExpanded,
  fingerprint,
  hasLines,
  isGlobal,
  isShown,
  sortFiles,
  withRecordedPaths,
} from "./files.ts";
import { createFilters } from "./filtering.ts";
import { previewKind, previewPanes, previewToggles } from "./media.ts";
import { forgetSaved, readSaved, writeSaved } from "./saved.ts";
import { preferences } from "./settings.ts";

export {
  changesOf,
  comparePaths,
  completeWhole,
  globalTarget,
  isGlobal,
  isShown,
  kindOf,
  kindOfPath,
  kinds,
  matchesName,
  opensCollapsed,
  expandedTurn,
  forgetExpanded,
  rememberFile,
  stats,
  statuses,
  statusOf,
  wholeFile,
  withRecordedPaths,
  type Change,
  type Kind,
  type OpenedFile,
  type Status,
  type Target,
} from "./files.ts";

function createReviewState() {
  const [store, setStore] = createStore({
    review: undefined as Omit<ReviewResponse, "patch" | "files"> | undefined,
    comments: [] as Comment[],
    /** Files marked viewed, by name, each with the fingerprint of the changes that were. */
    viewed: {} as Record<string, string>,
    loading: true,
    error: "",
    submitted: false,
  });
  // Parsed diffs stay out of the store: they go to the highlighter workers,
  // which cannot clone store proxies, and they never change in place.
  const [files, setFiles] = createSignal<FileDiffMetadata[]>([]);
  const filesByName = createMemo(() => {
    const byName = new Map<string, FileDiffMetadata>();
    for (const file of files()) if (!byName.has(file.name)) byName.set(file.name, file);
    return byName;
  });
  const fileByName = (name: string) => filesByName().get(name);

  /** Files the reviewer switched between preview and code, against the settings. */
  const [previews, setPreviews] = createStore<Record<string, boolean>>({});
  /** Whether a file with a preview and code is shown rendered, in place of its code. An image Git
   * took for text (no NUL in it) is still an image. */
  const isPreviewed = (name: string) => previews[name] ?? previewedFirst(name);
  /** As a file opens: by what its sides are (an SVG renamed to text is still an SVG on one). */
  function previewedFirst(name: string) {
    const file = fileByName(name);
    const paths = file ? previewPanes(file).map((pane) => pane.path) : [name];
    if (paths.some((path) => /\.svg$/i.test(path))) return preferences.settings.previewSvg;
    if (paths.some((path) => previewKind(path) === "markdown")) return preferences.settings.previewMarkdown;
    // An image Git took for text (no NUL in it) is still an image.
    return true;
  }
  const setPreviewed = (name: string, shown: boolean) =>
    setPreviews((s) => {
      s[name] = shown;
    });
  /** Names every choice of preview, so what draws them knows when one changed. */
  const previewChoices = () =>
    [
      preferences.settings.previewSvg,
      preferences.settings.previewMarkdown,
      ...Object.entries(previews).map(([name, shown]) => `${name}:${shown}`),
    ].join("|");
  /** Whether the diff shows a file's lines: not when it has none, or is shown as its preview. */
  const showsCode = (file: FileDiffMetadata) =>
    file.hunks.length > 0 && !(previewToggles(file) && isPreviewed(file.name));
  let loads = 0;
  let restored = false;

  // Saved on a microtask of its own: setters apply only once flushed, and flush() is a no-op
  // inside an effect, which some callers are. Calls in one turn save once.
  let remembering = false;
  const remember = () => {
    if (remembering) return;
    remembering = true;
    queueMicrotask(() => {
      remembering = false;
      flush();
      if (!store.review || store.submitted) return;
      const { comments, viewed } = snapshot(store);
      const where = browsing.browsing();
      writeSaved(store.review.session, {
        comments,
        viewed,
        browsing: where,
        exploring: filters.showUnchanged(),
      });
    });
  };

  // Each part reads the others only when asked, never while it is made, so they can refer to
  // each other in any order.
  const browsing = createBrowsing({
    scopeKey: () => store.review?.scopeKey ?? "",
    loading: () => store.loading,
    turn: () => loads,
    fileByName,
    treePaths: (): readonly string[] => filters.treePaths(),
    writingOn: (): string | undefined => comments.composer()?.file,
    remember,
  });
  const filters = createFilters({
    files,
    comments: () => store.comments,
    isViewed: (name: string): boolean => isViewed(name),
    catalog: browsing.catalog,
  });
  const comments = createComments({
    store,
    setStore,
    fileByName,
    browsedText: browsing.browsedText,
    openedByName: browsing.openedByName,
    openedFiles: browsing.openedFiles,
    sortedFiles: filters.sortedFiles,
    visibleFiles: filters.visibleFiles,
    showsCode,
    remember,
  });
  createEffect(filters.treePaths, browsing.follow);

  let requestedScope: Scope | undefined;
  async function load(scope?: Scope) {
    requestedScope = scope;
    const turn = ++loads;
    setStore((s) => {
      s.loading = true;
      s.error = "";
    });
    try {
      const { patch, files: recorded, ...review } = await loadReview(scope);
      if (turn !== loads) return; // Something else was chosen meanwhile.
      const files = parsePatchFiles(patch, {
        cacheKeyPrefix: `${review.session}:${Date.now()}:`,
      }).flatMap((entry) => entry.files);
      // Git's record of each file, in the same order, names it when the parser could not.
      const named =
        recorded?.length === files.length
          ? files.map((file, at) => withRecordedPaths(file, recorded[at]!))
          : files;
      // Only Yin's own diffs are known to give three lines of context; a pull request's patch is its forge's.
      const parsed = review.scope.kind === "pr" ? named : named.map(completeWhole);
      const target = comments.composer();
      const before = target && comments.excerptAt(target);
      // Before the old files go: a comment on lines the new ones lack is kept as written.
      const next = target && parsed.find((file) => file.name === target.file);
      const old = [...expanded];
      expanded.clear();
      const stays =
        !target ||
        isGlobal(target) ||
        (next && (!hasLines(target) || (before && isShown(next, { ...target, excerpt: before }))));
      if (!stays) {
        for (const [name, text] of old) expanded.set(name, text);
        comments.keepWriting();
      }
      // The new read's files have shown nothing whole yet; what read them follows.
      forgetExpanded();
      const saved = restored ? undefined : readSaved(review.session);
      restored = true;
      const reread = saved ? saved.browsing : browsing.browsing();
      browsing.reset();
      // A path that turned from a link into a file, or back, is two diffs: a deletion and an
      // addition. The page shows a path once, as what it is now.
      const byName = new Map<string, FileDiffMetadata>();
      for (const file of parsed)
        if (!byName.has(file.name) || byName.get(file.name)!.type === "deleted") byName.set(file.name, file);
      setFiles(sortFiles([...byName.values()]));
      setStore((s) => {
        s.review = review;
        s.loading = false;
        // Switching what is under review keeps what is written.
        if (saved) {
          s.comments = saved.comments ?? [];
          s.viewed = saved.viewed ?? {};
        }
      });
      if (saved?.exploring) filters.setShowUnchanged(true);
      // What was browsed is read again from what is now under review.
      // Once the new review is in place: its key, and its emptied texts.
      flush();
      if (reread !== undefined)
        void browsing.browse(reread).catch(() => {
          if (turn === loads) browsing.stopBrowsing();
        });
    } catch (error) {
      if (turn !== loads) return;
      setStore((s) => {
        s.loading = false;
        s.error = error instanceof Error ? error.message : String(error);
      });
    }
  }

  function isViewed(name: string): boolean {
    const mark = store.viewed[name];
    const file = mark === undefined ? undefined : fileByName(name);
    return file !== undefined && mark === fingerprint(file);
  }

  /** Returns whether the file is now viewed. */
  function toggleViewed(name: string): boolean {
    const file = fileByName(name);
    const viewed = file !== undefined && !isViewed(name);
    setStore((s) => {
      if (viewed) s.viewed[name] = fingerprint(file);
      else delete s.viewed[name];
    });
    remember();
    return viewed;
  }

  let sending = false;
  async function finish() {
    if (!store.review || sending || store.submitted) return;
    sending = true;
    try {
      comments.keepWriting();
      // The server ends with the review: a setting just changed is saved first.
      await preferences.flushSaves();
      await submit({ comments: snapshot(store).comments, session: store.review.session });
      forgetSaved(store.review.session);
      setStore((s) => {
        s.submitted = true;
      });
      flush(); // The page may close at once, and must not ask about comments it just sent.
    } finally {
      sending = false;
    }
  }

  // What only this module drives stays here.
  const { follow: _follow, reset: _reset, ...browsed } = browsing;
  return {
    store,
    files,
    fileByName,
    ...filters,
    ...browsed,
    ...comments,
    load,
    retry: () => load(requestedScope),
    isPreviewed,
    setPreviewed,
    previewChoices,
    showsCode,
    isViewed,
    toggleViewed,
    finish,
  };
}

export const state = createRoot(createReviewState);
