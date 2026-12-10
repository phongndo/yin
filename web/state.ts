//! The review's state: one Solid store for what the reviewer writes, and a plain
//! signal for the parsed diff. It belongs to one run of Yin: the tab keeps it
//! over a reload, and no other review sees it. The parts live in their own modules:
//! filtering.ts, browsing.ts and comments.ts; files.ts has what needs no state.

import { parsePatchFiles, type FileDiffMetadata } from "@pierre/diffs";
import { createEffect, createMemo, createRoot, createSignal, createStore, flush, snapshot } from "solid-js";
import { toast } from "@ui-sdk/solid/toast";
import type { Comment, Scope } from "../src/protocol.ts";
import { loadFirst, loadReview, scopeQuery, submit } from "./api.ts";
import { createBrowsing } from "./browsing.ts";
import {
  due,
  failureOf,
  initial,
  isCurrent,
  isReading,
  isStale,
  reviewOf,
  step,
  type Event,
  type Lifecycle,
} from "./lifecycle.ts";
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
import { previewKind, previewPanes, previewsWhole, previewToggles } from "./media.ts";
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
    comments: [] as Comment[],
    /** Files marked viewed, by name, each with the fingerprint of the changes that were. */
    viewed: {} as Record<string, string>,
  });
  // Where the page is in its review (lifecycle.ts). `life` is the truth, read to decide; the
  // signal is the same value for what draws it, current once flushed. Only `dispatch` writes them.
  let life: Lifecycle = initial;
  const [lifecycle, setLifecycle] = createSignal<Lifecycle>(initial);
  /** Applies an event; false when it did not apply where the page is. */
  function dispatch(event: Event): boolean {
    const next = step(life, event);
    if (next === life) return false;
    life = next;
    setLifecycle(next);
    return true;
  }
  /** The run as it is now, read past whatever an earlier check concluded about it. */
  const current = (): Lifecycle["run"] => life.run;
  const review = () => reviewOf(lifecycle());
  const run = () => lifecycle().run;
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
  /** Whether a file can be shown as its preview or its code: a changed one with both, or one
   * opened whole that is drawn from its text (an SVG). */
  const togglesPreview = (name: string) => {
    const file = fileByName(name);
    return file ? previewToggles(file) : browsing.openedByName(name) !== undefined && previewsWhole(name);
  };
  /** Whether the diff shows a file's lines: not when it has none, or is shown as its preview. */
  const showsCode = (file: FileDiffMetadata) =>
    file.hunks.length > 0 && !(previewToggles(file) && isPreviewed(file.name));
  let restored = false;
  // The file a reload was browsing, while it is read again: saved as where the reader is until it
  // shows, or something else is chosen.
  let restoring: string | undefined;

  // Saved on a microtask of its own: setters apply only once flushed, and flush() is a no-op
  // inside an effect, which some callers are. Calls in one turn save once.
  let remembering = false;
  const remember = () => {
    if (remembering) return;
    remembering = true;
    queueMicrotask(() => {
      remembering = false;
      flush();
      // Kept for the review written on, until it is sent.
      const now = life.run;
      if (now.kind === "starting" || now.kind === "sent") return;
      const { comments, viewed } = snapshot(store);
      const where = browsing.browsing() ?? restoring;
      writeSaved(
        now.review.session,
        { comments, viewed, browsing: where, exploring: filters.showUnchanged() },
        scopeQuery(now.review.scope),
      );
    });
  };

  // Each part reads the others only when asked, never while it is made, so they can refer to
  // each other in any order.
  const browsing = createBrowsing({
    scopeKey: () => reviewOf(life)?.scopeKey ?? "",
    loading: () => isReading(life),
    turn: () => life.turn,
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
    review: () => reviewOf(life),
    lifecycle,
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
    // A review being sent, or sent, is not read again.
    if (!dispatch({ kind: "read" })) return;
    requestedScope = scope;
    const turn = life.turn;
    let lost: string | undefined;
    try {
      const {
        patch,
        files: recorded,
        ...review
      } = await (scope || restored ? loadReview(scope) : loadFirst((why) => (lost = why)));
      if (!isCurrent(life, turn)) return; // Something else was chosen meanwhile, or it was sent.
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
      // Read: the review is this one now, unless another run answered while comments written for
      // this one are unsent. Those go only to the run they were written on, so they stay, to copy,
      // and nothing of what was read replaces what they are about.
      dispatch({ kind: "readDone", turn, review, unsent: comments.hasUnsent() });
      if (life.run.kind !== "open") return;
      if (lost)
        toast.warning(`Back to what Yin was opened with: what you had selected can't be read. ${lost}`, {
          id: "lost",
        });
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
      const { comments: written, viewed: writtenViewed } = snapshot(store);
      restored = true;
      const reread = saved ? saved.browsing : (browsing.browsing() ?? restoring);
      restoring = reread;
      browsing.reset();
      // A path that turned from a link into a file, or back, is two diffs: a deletion and an
      // addition. The page shows a path once, as what it is now.
      const byName = new Map<string, FileDiffMetadata>();
      for (const file of parsed)
        if (!byName.has(file.name) || byName.get(file.name)!.type === "deleted") byName.set(file.name, file);
      setFiles(sortFiles([...byName.values()]));
      setStore((s) => {
        // Switching what is under review keeps what is written. What the tab kept from before a
        // reload joins anything written while it was read again.
        if (saved) {
          const kept = saved.comments ?? [];
          const ids = new Set(kept.map((comment) => comment.id));
          s.comments = [...kept, ...written.filter((comment) => !ids.has(comment.id))];
          s.viewed = { ...saved.viewed, ...writtenViewed };
        }
      });
      if (saved?.exploring) filters.setShowUnchanged(true);
      // What was written before any review was here to save it for, saved now.
      remember();
      // What was browsed is read again from what is now under review.
      // Once the new review is in place: its key, and its emptied texts.
      flush();
      if (reread !== undefined) {
        // Over once it shows, fails, or gives way to something else; a read again ("loading")
        // takes it on.
        const over = () => {
          if (life.turn !== turn) return;
          restoring = undefined;
          remember();
        };
        void browsing.browse(reread).then(
          (outcome) => outcome !== "loading" && over(),
          () => {
            if (life.turn !== turn) return;
            restoring = undefined;
            browsing.stopBrowsing();
          },
        );
      }
    } catch (error) {
      dispatch({ kind: "readFailed", turn, message: error instanceof Error ? error.message : String(error) });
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

  /** Keeps what is written to copy: the run it was written for is gone. */
  const orphan = () => dispatch({ kind: "orphan" });

  /** Sends the review, and returns the comments sent: what was written while they were on their
   * way is not among them, and the review, ended, never gets it. While it is sent, nothing
   * replaces the review on screen, so the review sent is the one Finish was clicked on. */
  async function finish(): Promise<readonly Comment[] | undefined> {
    if (life.run.kind !== "open") return undefined;
    // A read on its way is called off: what is sent is what is on screen.
    const calledOff = life.read.kind === "reading";
    // What is sent is what is written at the click, the comment being written with it; anything
    // written or changed after it, while the send is on its way, came too late for it.
    comments.keepWriting();
    if (!dispatch({ kind: "send", comments: store.comments })) return undefined;
    const sending = current();
    if (sending.kind !== "sending") return undefined;
    const { review, submission } = sending;
    try {
      // The server ends with the review: a setting just changed is saved first.
      await preferences.flushSaves();
      await submit({ comments: [...submission], session: review.session });
      forgetSaved(review.session);
      dispatch({ kind: "sent" });
      flush(); // The page may close at once, and must not ask about comments it just sent.
      return submission;
    } catch (error) {
      dispatch({ kind: "sendFailed" });
      // Not sent: the read called off for it (a refresh, another scope) goes on.
      if (calledOff) void load(requestedScope);
      throw error;
    }
  }

  // What only this module drives stays here.
  const { follow: _follow, reset: _reset, ...browsed } = browsing;
  return {
    store,
    lifecycle,
    review,
    run,
    /** Whether the review was sent: the page has nothing more to do with it. */
    isSent: () => run().kind === "sent",
    /** Whether another run of Yin answers now, so what is written can only be copied. */
    isOrphaned: () => run().kind === "orphaned",
    /** Whether the page waits on a read of its review. */
    loading: () => isReading(lifecycle()),
    /** What is being read to be under review next, if anything is. */
    coming: () => (isReading(life) ? requestedScope : undefined),
    /** Why the last read of the review failed, or "". */
    failure: () => failureOf(lifecycle()),
    /** Records late comments as copied: the reader has them. */
    markCopied: (copied: readonly Comment[]) => dispatch({ kind: "copied", comments: copied }),
    /** The server said which session it runs. */
    heard: (session: string) => dispatch({ kind: "heard", session }),
    /** The repository's version, as the server says it now. */
    changed: (version: number) => dispatch({ kind: "changed", version }),
    /** Whether the repository changed since the review shown was read. */
    isStale: () => isStale(lifecycle()),
    /** What the page must do about the session the server runs now (lifecycle.ts `due`). */
    due: () => due(lifecycle(), comments.hasUnsent()),
    files,
    fileByName,
    ...filters,
    ...browsed,
    // What the reader chooses has the say over a reload's file still pending.
    browse: (name: string) => {
      restoring = undefined;
      return browsing.browse(name);
    },
    stopBrowsing: () => {
      restoring = undefined;
      browsing.stopBrowsing();
    },
    ...comments,
    load,
    orphan,
    retry: () => load(requestedScope),
    isPreviewed,
    setPreviewed,
    previewChoices,
    togglesPreview,
    showsCode,
    isViewed,
    toggleViewed,
    finish,
  };
}

export const state = createRoot(createReviewState);
