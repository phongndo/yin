import type { DiffLineAnnotation, FileDiffMetadata, SelectedLineRange } from "@pierre/diffs";
import { Popover, PopoverContent, PopoverTitle, PopoverTrigger } from "@ui-sdk/solid/popover";
import { toast, Toast, ToastAction, ToastRegion, ToastTitle } from "@ui-sdk/solid/toast";
import {
  createEffect,
  createMemo,
  createSignal,
  createStore,
  flush,
  For,
  onSettled,
  Show,
  lazy,
} from "solid-js";
import type { Comment } from "../src/protocol.ts";
import { stayConnected } from "./api.ts";
import { createDiffView, type DiffView, type Note } from "./diff.ts";
import { copyText, feedbackText } from "./feedback.ts";
import { createHandlers } from "./handlers.ts";
import { bindActions } from "./hotkeys.ts";
import { createNavigation } from "./navigation.ts";
import { createPanels, minWidth } from "./panels.ts";
import { createPull, PULL } from "./pull.ts";
import { FileHeader } from "./FileHeader.tsx";
import { MediaPreview } from "./MediaPreview.tsx";
import { Icon } from "./Icon.tsx";
import { CommentsSide } from "./CommentsPanel.tsx";
import { CommentCard, Composer } from "./Notes.tsx";
import { openPalette, Palette } from "./Palette.tsx";
import {
  expandedTurn,
  kindOf,
  kinds,
  opensCollapsed,
  state,
  stats,
  isGlobal,
  wholeFile,
  type Kind,
  type OpenedFile,
  type Target,
} from "./state.ts";
import { ScopePicker } from "./ScopePicker.tsx";
import { defaults, preferences, restoreDefaults } from "./settings.ts";
import { Sidebar } from "./Sidebar.tsx";
import { tabIcon, tabTitle } from "./tab.ts";
import { Splitter } from "./splitter.ts";
import {
  narrow,
  shownLayout,
  setOwnFiles,
  setOwnLayout,
  touchOnly,
  setSettingsOpen,
  settingsOpen,
} from "./ui.ts";

const SettingsDialog = lazy(() =>
  import("./SettingsDialog.tsx").then((m) => ({ default: m.SettingsDialog })),
);

const title = (word: string) => word[0]!.toUpperCase() + word.slice(1);
const { settings } = preferences;

export function App() {
  const { store } = state;
  const {
    sidebar,
    setSidebar,
    commentsShown,
    setComments,
    setViewportWidth,
    sidebarWidth,
    commentsWidth,
    setSidebarWidth,
    setCommentsWidth,
    sidebarMax,
    commentsMax,
  } = createPanels();
  let barElement: HTMLElement | undefined;
  const pulling = createPull(
    () => barElement,
    () => openPalette(),
  );
  const [collapsed, setCollapsed] = createStore<Record<string, boolean>>({});
  const reviewFolds = new Map<string, boolean>();
  let scroller: HTMLElement | undefined;
  let diff: DiffView | undefined;
  let disconnect: (() => void) | undefined;

  // Lines added and removed per kind of file, and in all.
  const breakdown = createMemo(() => {
    const rows = new Map<Kind | "total", { additions: number; deletions: number }>();
    for (const key of [...kinds, "total"] as const) rows.set(key, { additions: 0, deletions: 0 });
    for (const file of state.files()) {
      const counts = stats(file);
      for (const key of [kindOf(file), "total"] as const) {
        const row = rows.get(key)!;
        row.additions += counts.additions;
        row.deletions += counts.deletions;
      }
    }
    return rows;
  });
  const totals = () => breakdown().get("total")!;
  const number = new Intl.NumberFormat();
  const commentCount = () => store.comments.length;
  /** Where a finished review went: with no comments it passed, which a harness may take quietly.
   * Only what it was finished with counts, not what was written after. */
  const sent = () => {
    const run = state.run();
    return run.kind === "sent" && run.sent.some((comment) => comment.body.trim())
      ? "Sent to the agent."
      : "The review passed.";
  };
  /** Only an open review is finished; with no comments that passes the changes, so there must be
   * some to pass. */
  const canFinish = () =>
    state.run().kind === "open" &&
    (state.hasUnsent() || (!state.loading() && !state.failure() && state.files().length > 0));

  function annotationsFor(name: string): DiffLineAnnotation<Note>[] {
    const composer = state.composer();
    const annotations: DiffLineAnnotation<Note>[] = [];
    const add = (target: Target, metadata: Note) => {
      const lineNumber = state.lineOf(target);
      if (lineNumber === undefined) return;
      // Above a file's lines, the side must be one the file has.
      const top = state.fileByName(name)?.type === "deleted" ? "deletions" : "additions";
      const side = lineNumber ? target.side : top;
      annotations.push({ side, lineNumber, metadata } as DiffLineAnnotation<Note>);
    };
    // An editor takes its comment's place; a new one goes below what is there.
    const editing = composer?.file === name ? composer : undefined;
    for (const comment of state.orderedOn(name)) {
      if (editing && comment.id === editing.id) add(editing, { kind: "composer", target: editing });
      else add(comment, { kind: "comment", id: comment.id });
    }
    if (editing && !editing.id) add(editing, { kind: "composer", target: editing });
    return annotations;
  }

  function comment() {
    const target = diff?.commentTarget();
    if (target) openComposer(target.file, target.range);
    else toast.info("Select lines first, or point at one.", { id: "hint" });
  }

  function openComposer(file: string, range: SelectedLineRange) {
    const side = range.endSide ?? range.side ?? "additions";
    const sameSide = (range.side ?? side) === side;
    const target: Target = {
      file,
      side,
      start: sameSide ? Math.min(range.start, range.end) : range.end,
      end: sameSide ? Math.max(range.start, range.end) : range.end,
    };
    compose(target);
  }

  /** Opens an editor, in the diff or, for what it has no place for, in the sidebar. */
  function compose(target: Target) {
    state.compose(target);
    if (state.lineOf(target) === undefined) return setComments(true);
    if (collapsed[target.file]) setFileCollapsed(target.file, false);
    // The header stays on screen while the file's first line, which this goes above, scrolls away.
    if (state.lineOf(target) === 0 && currentFile() === target.file) diff?.scrollToFile(target.file);
  }

  function rememberFold(file: string, value: boolean) {
    if (!state.isBrowsing()) reviewFolds.set(file, value);
    setCollapsed((s) => {
      s[file] = value;
    });
  }

  function setFileCollapsed(file: string, value: boolean) {
    rememberFold(file, value);
    diff?.setCollapsed(file, value);
  }

  // Collapses every listed file, or expands them all when they already are.
  // Of the files on screen: the review's, or those browsed.
  const allCollapsed = () => {
    const files = shown().items;
    return files.length > 0 && files.every((file) => collapsed[file.name]);
  };
  function toggleAll() {
    const value = !allCollapsed();
    for (const file of shown().items) rememberFold(file.name, value);
    diff?.setCollapsedAll(() => value);
  }

  /** Shows a file rendered, or its code; false when it has no other view. */
  function togglePreview(name: string) {
    if (!state.togglesPreview(name)) return false;
    state.setPreviewed(name, !state.isPreviewed(name));
    if (collapsed[name]) setFileCollapsed(name, false);
    // A comment being written on lines the preview hides goes on in the comments panel: open it.
    flush();
    const draft = state.composer();
    if (draft?.file === name && state.lineOf(draft) === undefined) setComments(true);
    return true;
  }

  function toggleViewed(file: string) {
    if (!state.fileByName(file)) return false; // An unchanged file has nothing to view.
    const viewed = state.toggleViewed(file);
    setFileCollapsed(file, viewed);
    // A fold caused by a Viewed mark expires with the mark when the file changes.
    if (viewed) reviewFolds.delete(file);
    return viewed;
  }

  /** The page can't send its comments any more: it says why, and offers them to copy. */
  const showStopped = (why: string) =>
    toast.warning(`${why} Your comments are still here, but can only be copied.`, {
      id: "disconnected",
      duration: Infinity,
      dismissible: false,
      action: { label: "Copy feedback", onAction: () => void copyFeedback() },
      // Copying leaves the comments here, so the offer stays.
      onDismiss: (details) => details.reason === "action" && details.cancel(),
    });
  // Whether Yin answers the page. With where the review is, it says whether the page can still
  // send, and the one warning that it can't follows from them both: shown, changed or gone.
  const [connected, setConnected] = createSignal(true);
  const stopped = createMemo(() => {
    const run = state.run().kind;
    if (run === "orphaned") return "Yin restarted for another review.";
    if (run !== "sent" && !connected()) return "Yin stopped.";
    return undefined;
  });
  // Another run of Yin on this port knows nothing of what this page drew. With nothing written it
  // is read again there; comments are about the review they were written on, so then the page
  // keeps them to copy, and reads the new run once they are deleted. Decided from what the server
  // said and when (lifecycle.ts `due`), also for a session heard while Finish was on its way. The
  // new run is read as it was started, not with what this page last chose to see.
  createEffect(state.due, (due) => {
    if (due === "orphan") state.orphan();
    else if (due === "read") void state.load();
  });
  createEffect(stopped, (why) => {
    if (why) showStopped(why);
    else toast.dismiss("disconnected");
  });
  // The tab says which review it is, and whether it needs the reader (tab.ts).
  const icon = document.querySelector<HTMLLinkElement>("link[rel=icon]");
  createEffect(
    () => ({
      title: tabTitle({
        review: state.review(),
        unsent: state.unsentCount(),
        // Only an open review can be read again, as the Refresh button says.
        stale: state.isStale() && state.run().kind === "open",
        orphaned: state.isOrphaned(),
      }),
      icon: tabIcon(state.hasUnsent()),
    }),
    (tab) => {
      document.title = tab.title;
      // Setting the same icon again makes some browsers fetch and redraw it.
      if (icon && icon.href !== tab.icon) icon.href = tab.icon;
    },
  );
  onSettled(() => {
    if (!scroller) return;
    diff = createDiffView(scroller, {
      annotationsFor,
      renderNote: (note) =>
        note.kind === "comment" ? (
          <CommentCard id={note.id} onEdit={compose} />
        ) : (
          <Composer target={note.target} />
        ),
      renderMedia: (file, side) => {
        // Keep a mounted preview on the read that supplied its file until CodeView replaces it.
        const review = { key: state.review()?.scopeKey ?? "", read: state.review()?.read ?? -1 };
        return <MediaPreview file={file} side={side} review={review} />;
      },
      previewed: state.isPreviewed,
      renderHeader: (name) => (
        <FileHeader
          name={name}
          folded={collapsed[name] ?? false}
          onFold={() => setFileCollapsed(name, !(collapsed[name] ?? false))}
          onPreview={() => togglePreview(name)}
          onComment={() => compose(wholeFile(name))}
          onViewed={() => toggleViewed(name)}
        />
      ),
      onComment: openComposer,
      onCollapsedChange: rememberFold,
      scopeKey: () => state.review()?.scopeKey ?? "",
      onEdge: (edge) => state.extendBrowsing(edge),
    });
    diff.setLayout(shownLayout());
    disconnect = stayConnected({
      lost: () => setConnected(false),
      back: () => setConnected(true),
      changed: state.changed,
      session: state.heard,
      unsent: state.hasUnsent,
    });
    // Nothing outlives the review, so closing it with comments unsent asks first.
    const onBeforeUnload = (event: BeforeUnloadEvent) => {
      if (state.hasUnsent()) event.preventDefault();
    };
    addEventListener("beforeunload", onBeforeUnload);
    const onResize = () => setViewportWidth(innerWidth);
    addEventListener("resize", onResize);
    void state.load();
    return () => {
      removeEventListener("resize", onResize);
      removeEventListener("beforeunload", onBeforeUnload);
      disconnect?.();
      diff?.destroy();
    };
  });

  /** What the page shows: the review, or while browsing a window of the tree's files. */
  const shown = createMemo(() =>
    state.isBrowsing()
      ? { browsing: true, items: state.windowItems() }
      : { browsing: false, items: state.visibleFiles() as ReadonlyArray<FileDiffMetadata | OpenedFile> },
  );
  // Exploring ends with the files it was showing: the review comes back.
  createEffect(state.showUnchanged, (exploring, before) => {
    if (before && !exploring && state.isBrowsing()) state.stopBrowsing();
  });
  // Where the reader was in the review, to come back to after browsing.
  let reviewPlace: ReturnType<DiffView["anchor"]> | undefined;
  createEffect(shown, ({ browsing, items }, before) => {
    if (browsing && !before?.browsing) reviewPlace = diff?.anchor();
    // Back in the review, the reader is where they left it; browsing, files come and go
    // above and below them while they stay put.
    const place =
      !browsing && before?.browsing ? reviewPlace : browsing && before?.browsing ? diff?.anchor() : keepPlace;
    keepPlace = undefined;
    // What was being written on a file no longer shown has nowhere to show now.
    const target = state.composer();
    if (target && !isGlobal(target) && !items.some((item) => item.name === target.file)) state.keepWriting();
    // Keep what the reviewer folded when a filter changes; new files start from the defaults.
    // Browsing, a file opens as it comes into the window, and stays as the reader leaves it.
    const had = new Set(before?.browsing ? before.items.map((item) => item.name) : []);
    const next: Record<string, boolean> = {};
    for (const item of items)
      next[item.name] = browsing
        ? had.has(item.name) && (collapsed[item.name] ?? false)
        : (reviewFolds.get(item.name) ??
          (state.isViewed(item.name) || ("hunks" in item && opensCollapsed(item, settings.foldGenerated))));
    setCollapsed((s) => void Object.assign(s, next));
    diff?.setExpanded(browsing || settings.wholeFiles);
    diff?.setFiles(items, (name) => next[name] ?? false);
    requestAnimationFrame(() => {
      if (place) diff?.restore(place);
      if (browsing) diff?.checkEdges();
    });
  });

  // A file the reader has not folded by hand follows the setting as it changes; one shown
  // while browsing opens as it comes, whatever the setting.
  createEffect(
    () => settings.foldGenerated,
    (fold) => {
      if (state.isBrowsing()) return;
      const next: Record<string, boolean> = {};
      for (const item of shown().items)
        next[item.name] =
          reviewFolds.get(item.name) ??
          (state.isViewed(item.name) || ("hunks" in item && opensCollapsed(item, fold)));
      setCollapsed((s) => void Object.assign(s, next));
      diff?.setCollapsedAll((name) => next[name] ?? false);
    },
    { defer: true },
  );

  // While a comment is written the diff shows its lines picked, however it was opened (a
  // line's number or +, Shift along the numbers, a key, editing one); they are let go as it
  // closes. Set after the frame: the gutter's + selects its own line once its handler is done.
  createEffect(
    () => state.composer(),
    (target, before) => {
      if (!target) {
        if (before) diff?.clearSelection();
        return;
      }
      if (target.start === 0 || target.file === "") return;
      requestAnimationFrame(() => {
        if (state.composer() === target) diff?.select(target.file, target.side, target.start, target.end);
      });
    },
  );
  // Comments are drawn by id, side and line, and previews by whether they are on; re-annotate
  // only when one of those changes.
  createEffect(
    () =>
      [
        state.composer(),
        store.comments.map((c) => `${c.id}:${c.side}:${c.end}`).join(),
        state.previewChoices(),
        // A file's whole text read: a comment waiting above it may now go beside its line.
        expandedTurn(),
      ] as const,
    () => diff?.refreshAnnotations(),
    { defer: true },
  );

  createEffect(shownLayout, (value) => diff?.setLayout(value));
  // Whole files, or folded to their changes; browsing always reads them whole.
  createEffect(
    () => settings.wholeFiles || state.isBrowsing(),
    (whole) => diff?.setExpanded(whole),
    { defer: true },
  );
  // Remember a layout chosen with the toggle; "auto" stays auto until then.
  const chooseLayout = (value: "split" | "unified" | "auto") => {
    if (touchOnly()) return setOwnLayout(value);
    preferences.update({ layout: value });
  };
  // Only what the diff draws with: a panel's width or a toggle elsewhere leaves it alone.
  createEffect(
    () => ({
      lightTheme: settings.lightTheme,
      darkTheme: settings.darkTheme,
      colorScheme: settings.colorScheme,
      indicators: settings.indicators,
      wordDiff: settings.wordDiff,
      wrap: settings.wrap,
      lineHeight: settings.lineHeight,
    }),
    (current) => {
      void diff?.configure(current);
    },
    { defer: true },
  );

  const currentFile = () => diff?.topFile() ?? state.visibleFiles()[0]?.name;
  const step = (direction: 1 | -1) => {
    const names = shown().items.map((file) => file.name);
    const index = names.indexOf(currentFile() ?? "");
    const next = names[Math.max(0, Math.min(names.length - 1, index + direction))];
    if (!next) return;
    diff?.scrollToFile(next);
  };

  const { openFile, browse, goToLine, openComment, editComment, stepComment, nextUnviewed } =
    createNavigation({
      diff: () => diff,
      isCollapsed: (name) => collapsed[name] ?? false,
      setFileCollapsed,
      compose,
      currentFile,
    });

  /** Copies comments, all of them unless told which; true when the reader has them. */
  async function copyFeedback(comments?: readonly Comment[]) {
    state.keepWriting();
    comments ??= store.comments;
    if (!comments.length) {
      toast.info("No comments to copy.", { id: "hint" });
      return false;
    }
    const copied = await copyText(feedbackText(comments, state.review()?.repository ?? ""));
    if (copied) toast.success("Feedback copied.", { id: "hint" });
    else toast.error("The browser did not allow copying.", { id: "hint" });
    return copied;
  }

  /** Hands the review back to the agent and closes the tab. */
  async function finish() {
    if (!canFinish()) return;
    try {
      const sent = await state.finish();
      if (!sent || !state.isSent()) return;
      disconnect?.();
      toast.dismiss("unsent");
      toast.dismiss("deleted");
      if (state.hasUnsent()) {
        // Written while the review was on its way, which ended with what was sent. The tab
        // stays, and asks before it closes, until what came too late is copied.
        toast.warning("Sent. What you wrote while it was sending was not: copy it to send it yourself.", {
          id: "late",
          duration: Infinity,
          action: {
            label: "Copy the rest",
            onAction: () => {
              state.keepWriting();
              // Plain copies, as they are now: what is acknowledged is what went to the clipboard.
              const rest = state.late();
              void copyFeedback(rest).then((copied) => copied && state.markCopied(rest));
            },
          },
          onDismiss: (details) => details.reason === "action" && details.cancel(),
        });
        return;
      }
      // The agent has the feedback; the tab has nothing left to do.
      window.close();
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error), {
        id: "unsent",
        duration: Infinity,
        action: { label: "Copy feedback", onAction: () => void copyFeedback() },
      });
    }
  }

  // Refreshing reads the review again in place. Whether it is outdated is the lifecycle's to say:
  // only a read that lands makes it current, not a click that may be refused.
  let keepPlace: ReturnType<DiffView["anchor"]> | undefined;
  async function refresh() {
    keepPlace = diff?.anchor();
    await state.load(state.review()?.scope);
  }

  const [settingsOpened, setSettingsOpened] = createSignal(false);
  createEffect(settingsOpen, (open) => {
    if (open) setSettingsOpened(true);
  });
  const { handlers, idle } = createHandlers({
    diff: () => diff,
    currentFile,
    finish: () => void finish(),
    copyFeedback: () => void copyFeedback(),
    refresh: () => void refresh(),
    comment,
    compose,
    toggleViewed,
    togglePreview,
    step,
    stepComment,
    nextUnviewed,
    isCollapsed: (name) => collapsed[name] ?? false,
    setFileCollapsed,
    toggleAll,
    chooseLayout,
    setSidebar,
    commentsShown,
    setComments,
  });
  bindActions(handlers, idle);

  return (
    <div
      class={{
        app: true,
        "no-sidebar": !sidebar(),
        "no-comments": !commentsShown(),
        "sidebar-right": settings.sidebarSide === "right",
      }}
      style={{ "--sidebar": `${sidebarWidth()}px`, "--comments": `${commentsWidth()}px` }}
    >
      <header
        class="bar"
        ref={(element) => (barElement = element)}
        onTouchStart={pulling.start}
        onTouchMove={pulling.move}
        onTouchEnd={pulling.end}
        onTouchCancel={pulling.cancel}
      >
        <div class="where">
          <button
            class="icon-button"
            title={preferences.hint(sidebar() ? "Hide the sidebar" : "Show the sidebar", "sidebar")}
            aria-expanded={sidebar() ? "true" : "false"}
            aria-controls="sidebar"
            onClick={() => setSidebar((shown) => !shown)}
          >
            <Icon name="sidebarLeft" />
          </button>
          <ScopePicker />
        </div>
        <div class="end">
          <Show when={state.isStale() && state.run().kind === "open"}>
            <button
              class="button quiet refresh"
              aria-label="Refresh"
              title={preferences.hint("The repository changed", "refresh")}
              onClick={() => void refresh()}
            >
              <Icon name="refresh" />
              <span class="refresh-label">Refresh</span>
            </button>
          </Show>
          <Popover openOnHover delay={250} closeDelay={150}>
            <PopoverTrigger class="summary">
              <span>
                {state.files().length} {state.files().length === 1 ? "file" : "files"}
              </span>
              <span class="add">+{number.format(totals().additions)}</span>
              <span class="del">−{number.format(totals().deletions)}</span>
            </PopoverTrigger>
            <PopoverContent class="breakdown" side="bottom" align="end" sideOffset={6}>
              <PopoverTitle class="sr-only">Changed lines</PopoverTitle>
              <table>
                <tbody>
                  <For
                    each={kinds.filter(
                      (kind) => breakdown().get(kind)!.additions + breakdown().get(kind)!.deletions > 0,
                    )}
                  >
                    {(kind) => (
                      <tr>
                        <th>{title(kind)}</th>
                        <td class="add">+{number.format(breakdown().get(kind)!.additions)}</td>
                        <td class="del">−{number.format(breakdown().get(kind)!.deletions)}</td>
                      </tr>
                    )}
                  </For>
                </tbody>
                <tfoot>
                  <tr>
                    <th>Total</th>
                    <td class="add">+{number.format(totals().additions)}</td>
                    <td class="del">−{number.format(totals().deletions)}</td>
                  </tr>
                </tfoot>
              </table>
            </PopoverContent>
          </Popover>
          <div class="actions">
            <button
              class="icon-button fold-all"
              title={preferences.hint(
                allCollapsed() ? "Expand every file" : "Collapse every file",
                "foldAll",
              )}
              aria-label={allCollapsed() ? "Expand every file" : "Collapse every file"}
              disabled={!shown().items.length}
              onClick={toggleAll}
            >
              <Icon name={allCollapsed() ? "chevrons" : "chevronsClose"} />
            </button>
            <button
              class="icon-button wide-only"
              title={preferences.hint(
                shownLayout() === "split" ? "Split · switch to unified" : "Unified · switch to split",
                "layout",
              )}
              aria-label={shownLayout() === "split" ? "Switch to unified" : "Switch to split"}
              onClick={() => chooseLayout(shownLayout() === "split" ? "unified" : "split")}
            >
              <Icon name={shownLayout() === "split" ? "diffSplit" : "diffUnified"} />
            </button>
            <button
              class={{ "icon-button": true, active: commentsShown() }}
              title={preferences.hint(
                commentsShown() ? "Hide the comments" : "Show the comments",
                "showComments",
              )}
              aria-pressed={commentsShown() ? "true" : "false"}
              onClick={() => setComments(!commentsShown())}
            >
              <Icon name="comment" />
            </button>
            <button
              class="icon-button"
              title={preferences.hint("Command palette", "palette")}
              onClick={() => openPalette()}
            >
              <Icon name="command" />
            </button>
            <button
              class="button primary"
              title={preferences.hint("Send your comments to the agent and close", "finish")}
              disabled={!canFinish()}
              onClick={() => void finish()}
            >
              Finish
              <span class="count" data-empty={commentCount() ? undefined : ""}>
                {commentCount()}
              </span>
            </button>
          </div>
        </div>
      </header>

      <Sidebar
        onClose={() => setSidebar(() => false)}
        onOpen={(path) => {
          if (narrow()) setOwnFiles(false);
          if (state.showUnchanged()) void browse(path);
          else openFile(path);
        }}
      />

      <Splitter
        class="resizer"
        aria-label="Resize the sidebar"
        aria-controls="sidebar"
        title="Drag to resize · double-click to reset"
        side={settings.sidebarSide}
        min={minWidth}
        max={sidebarMax()}
        value={sidebarWidth()}
        onValueChange={setSidebarWidth}
        onValueCommit={(width) => preferences.update({ sidebarWidth: width })}
        onDblClick={() => preferences.update({ sidebarWidth: defaults.sidebarWidth })}
      />

      <CommentsSide onOpen={openComment} onClose={() => setComments(false)} />

      <Splitter
        class="resizer comments-resizer"
        aria-label="Resize the comments"
        aria-controls="comments"
        title="Drag to resize · double-click to reset"
        side={settings.sidebarSide === "left" ? "right" : "left"}
        min={minWidth}
        max={commentsMax()}
        value={commentsWidth()}
        onValueChange={setCommentsWidth}
        onValueCommit={(width) => preferences.update({ commentsWidth: width })}
        onDblClick={() => preferences.update({ commentsWidth: defaults.commentsWidth })}
      />

      {/* The dialog and its theme catalog load the first time Settings opens. */}
      <Show when={settingsOpened()}>
        <SettingsDialog open={settingsOpen()} onOpenChange={setSettingsOpen} />
      </Show>

      <Palette
        run={(action) => handlers[action].run()}
        onOpenFile={openFile}
        onGoToLine={(file, line, side) => void goToLine(file, line, side)}
        onBrowse={(path) => void browse(path)}
        currentFile={currentFile}
        onFilterNames={(text) => {
          state.setNameQuery(text);
          if (text) setSidebar(() => true);
        }}
        onOpenComment={openComment}
        onEditComment={editComment}
        onFind={(text) => diff?.find(text)}
        onRestoreDefaults={restoreDefaults}
      />

      <main class="diff" ref={(element) => (scroller = element)} />

      <Show when={pulling.pull() > 0}>
        <output
          class={{ "pull-hint": true, ready: pulling.pull() >= PULL }}
          aria-label="Command palette"
          style={{ translate: `-50% ${Math.min(pulling.pull(), PULL * 1.5) * 0.6}px` }}
        >
          <Icon name="command" />
        </output>
      </Show>

      <Show when={state.loading() && !state.files().length}>
        <div class="overlay quiet">Reading changes…</div>
      </Show>
      <Show when={state.failure()}>
        <div class="overlay">
          <p>{state.failure()}</p>
          <button class="button" onClick={() => void state.retry()}>
            Try again
          </button>
        </div>
      </Show>
      <Show
        when={!state.loading() && !state.failure() && !state.files().length && !state.openedFiles().length}
      >
        <div class="overlay quiet">
          <p>
            {["changes", "commits"].includes(state.review()?.scope.kind ?? "")
              ? `${state.review()!.label}: nothing changed.`
              : `No changes in ${state.review()?.label ?? "this view"}.`}
          </p>
        </div>
      </Show>
      <Show
        when={
          !state.loading() &&
          !state.failure() &&
          state.files().length &&
          state.isFiltered() &&
          !shown().items.length &&
          !state.isSent()
        }
      >
        {/* Exploring, the sidebar may list unchanged files that match; one opens from there. */}
        <Show
          when={!state.treePaths().length}
          fallback={
            <div class="overlay quiet">
              <p>No changed files match. Open a file from the sidebar.</p>
            </div>
          }
        >
          <div class="overlay quiet">
            <p>No files match the current filters.</p>
            <button class="button" onClick={() => state.clearFilter()}>
              Clear filters
            </button>
          </div>
        </Show>
      </Show>
      <Show when={state.isSent()}>
        <div class="overlay">
          <p>
            {sent()}{" "}
            {state.hasUnsent()
              ? "What you wrote after it was not sent: copy it before closing this tab."
              : "You can close this tab."}
          </p>
        </div>
      </Show>
      <ToastRegion align="center" aria-label="Notifications">
        {() => (
          <Toast class="toast">
            <ToastTitle />
            <ToastAction class="link" />
          </Toast>
        )}
      </ToastRegion>
    </div>
  );
}
