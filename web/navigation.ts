//! Going somewhere in the diff: to a file, a line a search found, or a comment, in the review or
//! by browsing the repository. A search's way to its line goes on for a moment; going anywhere
//! else ends it, so two never pull the page two ways.

import { toast } from "@ui-sdk/solid/toast";
import { createSignal, flush } from "solid-js";
import type { Comment, Side } from "../src/protocol.ts";
import type { DiffView } from "./diff.ts";
import { state, type Target } from "./state.ts";
import { narrow, setOwnComments } from "./ui.ts";

export function createNavigation(deps: {
  diff: () => DiffView | undefined;
  isCollapsed: (name: string) => boolean;
  setFileCollapsed: (name: string, collapsed: boolean) => void;
  compose: (target: Target) => void;
  currentFile: () => string | undefined;
}) {
  const { diff, isCollapsed, setFileCollapsed, compose } = deps;
  let going: AbortController | undefined;
  const stopGoing = () => going?.abort();

  /** Goes to a file: a changed one in the review, any other by browsing it. */
  function openFile(path: string) {
    stopGoing();
    showFile(path);
  }
  function showFile(path: string) {
    if (!state.fileByName(path)) return void browse(path);
    const hidden = !state.visibleFiles().some((file) => file.name === path);
    const browsing = state.isBrowsing();
    // The review comes back from browsing, and a file still being read is no longer wanted.
    state.stopBrowsing();
    // A file the filter hides is shown by clearing it.
    if (hidden || browsing) {
      if (hidden) state.clearFilter();
      flush();
      // After the review's place is restored.
      return void requestAnimationFrame(() => showFile(path));
    }
    if (isCollapsed(path) && !state.isViewed(path)) setFileCollapsed(path, false);
    diff()?.scrollToFile(path);
  }

  /** Shows one file of the repository in place of the review: "superseded" when the reader chose
   * something else meanwhile, "failed" when it can't be read. */
  async function browse(path: string, quiet = false): Promise<"shown" | "superseded" | "failed"> {
    // An unchanged file is browsed among every file.
    if (!state.fileByName(path)) state.setShowUnchanged(true);
    try {
      const result = await state.browse(path);
      if (result === "superseded") return "superseded";
      // Not now: the review is being read again. A comment then opens where it is written.
      if (result === "loading") return "failed";
    } catch (error) {
      if (!quiet)
        toast.error(`${path}: ${error instanceof Error ? error.message : String(error)}`, { id: "hint" });
      return "failed";
    }
    flush();
    // CodeView takes the file on the next frame.
    await new Promise(requestAnimationFrame);
    diff()?.scrollToFile(path);
    return "shown";
  }

  /** Goes to a line a search found: in the review, or exploring among every file. */
  async function goToLine(file: string, line: number, side: Side) {
    stopGoing();
    const moved = new AbortController();
    going = moved;
    // The reader moving on ends it too.
    for (const name of ["wheel", "touchmove", "keydown", "pointerdown"])
      addEventListener(name, () => moved.abort(), { once: true, capture: true, signal: moved.signal });
    if (state.showUnchanged() || !state.fileByName(file)) {
      if ((await browse(file)) !== "shown") return moved.abort();
    } else showFile(file);
    // After whatever the file needed: the review back, a filter cleared, the file drawn.
    for (let frame = 0; frame < 3 && !moved.signal.aborted; frame++) await new Promise(requestAnimationFrame);
    if (moved.signal.aborted) return;
    if (isCollapsed(file)) setFileCollapsed(file, false);
    // A line beyond the diff's hunks shows once the file's whole text has come, which takes
    // a moment: go again until it has.
    for (let tries = 0; tries < 6 && !moved.signal.aborted; tries++) {
      diff()?.scrollToLine(file, line, side);
      await new Promise((done) => setTimeout(done, 250));
    }
    moved.abort();
  }

  // Stepping through comments goes in the order the diff shows them, from the last one gone to.
  const [lastComment, setLastComment] = createSignal<string>();

  /** Shows a comment in the diff, or opens it where it can be read. */
  function openComment(comment: Comment) {
    stopGoing();
    if (narrow()) setOwnComments(false); // The drawer would cover it.
    const unchanged = comment.file !== "" && !state.fileByName(comment.file);
    // One on a file the change leaves alone is read by browsing it.
    if (unchanged && !state.openedByName(comment.file))
      // One that can't be read opens to be read where it is written; the reader moving on
      // meanwhile is left where they went.
      return void browse(comment.file, true).then((result) => {
        if (result === "shown") openComment(comment);
        else if (result === "failed") compose(comment);
      });
    // One on the review's files is read in the review.
    if (!unchanged && comment.file && state.isBrowsing() && state.browsing() !== comment.file) {
      state.stopBrowsing();
      flush();
      return void requestAnimationFrame(() => openComment(comment));
    }
    const line = state.lineOf(comment);
    if (line === undefined) return compose(comment);
    setLastComment(comment.id);
    if (isCollapsed(comment.file)) setFileCollapsed(comment.file, false);
    if (line) diff()?.scrollToLine(comment.file, line, comment.side);
    else diff()?.scrollToFile(comment.file);
  }

  function editComment(comment: Comment) {
    openComment(comment);
    compose(comment);
  }

  function stepComment(direction: 1 | -1) {
    const list = state.ordered().filter((comment) => state.lineOf(comment) !== undefined);
    if (!list.length) {
      toast.info("No comments in the diff yet.", { id: "hint" });
      return;
    }
    const at = list.findIndex((comment) => comment.id === lastComment());
    const next = at < 0 ? (direction > 0 ? 0 : list.length - 1) : at + direction;
    openComment(list[(next + list.length) % list.length]!);
  }

  function nextUnviewed() {
    const names = state.visibleFiles().map((file) => file.name);
    const here = names.indexOf(deps.currentFile() ?? "");
    const next = [...names.slice(here + 1), ...names.slice(0, here + 1)].find(
      (name) => !state.isViewed(name),
    );
    if (next) openFile(next);
    else toast.info("Every file is viewed.", { id: "hint" });
  }

  return { openFile, browse, goToLine, openComment, editComment, stepComment, nextUnviewed };
}
