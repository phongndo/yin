//! The reviewer's comments: the one being written, the ones kept, and where the diff draws each.
//! What is being written lives here, not in an editor, because the diff drops and redraws its
//! editors as files, filters and layout change.

import type { FileDiffMetadata } from "@pierre/diffs";
import { createMemo, createSignal, flush, snapshot, type Accessor } from "solid-js";
import type { Comment } from "../src/protocol.ts";
import {
  excerpt,
  hasLines,
  isGlobal,
  canShow,
  isShown,
  linesOf,
  newId,
  type OpenedFile,
  type Target,
} from "./files.ts";
import { lateOf, type Lifecycle, type Review } from "./lifecycle.ts";
import { previewPanes } from "./media.ts";

interface Store {
  comments: Comment[];
}

/** A comment being written, and the scope note of what it was begun on (see `scopeNote`). */
type Composing = Target & { readonly on: string | undefined };

export function createComments(deps: {
  store: Store;
  setStore: (change: (store: Store) => void) => void;
  /** The review written on, as it is now. */
  review: () => Review | undefined;
  /** Where the page is in its review, to draw from. */
  lifecycle: Accessor<Lifecycle>;
  fileByName: (name: string) => FileDiffMetadata | undefined;
  browsedText: (name: string) => OpenedFile | undefined;
  openedByName: (name: string) => OpenedFile | undefined;
  openedFiles: Accessor<OpenedFile[]>;
  sortedFiles: Accessor<FileDiffMetadata[]>;
  visibleFiles: Accessor<FileDiffMetadata[]>;
  showsCode: (file: FileDiffMetadata) => boolean;
  remember: () => void;
}) {
  const { store, setStore, fileByName } = deps;
  // There is one at a time, with what was under review when it was begun: it is about that, also
  // when it is kept as the review is replaced.
  const [composer, setComposer] = createSignal<Composing>();
  const [composerText, setComposerText] = createSignal("");

  /** The comments on each file, by name; global ones under "". */
  const commentsByFile = createMemo(() => {
    const byFile = new Map<string, Comment[]>();
    for (const comment of store.comments) {
      const list = byFile.get(comment.file);
      if (list) list.push(comment);
      else byFile.set(comment.file, [comment]);
    }
    return byFile;
  });
  const commentsOn = (file: string): readonly Comment[] => commentsByFile().get(file) ?? [];

  const bodyOf = (id: string | undefined) =>
    (id && store.comments.find((comment) => comment.id === id)?.body) || "";

  /**
   * Names the commits, changes or pull request a comment was written against, as the repository's
   * commands take them ("commits a^..b", "change abc", "changes a::b"), the first one held too;
   * working-tree views need none.
   */
  const scopeNote = () => {
    const review = deps.review();
    const scope = review?.scope;
    if (scope?.kind === "pr") return `${review?.forge === "gitlab" ? "MR !" : "PR #"}${scope.number}`;
    if (scope?.kind === "commits")
      return scope.from === scope.to
        ? `commit ${scope.to.slice(0, 7)}`
        : `commits ${scope.from.slice(0, 7)}^..${scope.to.slice(0, 7)}`;
    if (scope?.kind === "changes")
      return review!.label
        .replace(/^C/, "c")
        .replace("–", "^..")
        .replace(" + uncommitted", " and uncommitted changes");
    return undefined;
  };

  const excerptAt = (target: Target) => {
    const file = fileByName(target.file);
    if (file) return excerpt(file, target.side, target.start, target.end);
    const whole = deps.browsedText(target.file);
    return whole && hasLines(target) ? linesOf(whole, target.start, target.end) : [];
  };

  /** Opens an editor on some lines, keeping whatever was being written elsewhere. */
  function compose({ file, side, start, end, id }: Target) {
    // Lines picked further from where a new comment started (Shift on the numbers) take the
    // draft with them; anywhere else, what was written is kept as its own comment.
    const draft = composer();
    if (
      draft &&
      !draft.id &&
      !id &&
      draft.file === file &&
      draft.side === side &&
      start <= draft.start &&
      draft.start <= end
    ) {
      setComposer({ file, side, start, end, on: draft.on });
      return;
    }
    keepWriting();
    setComposer({ file, side, start, end, id, on: scopeNote() });
    setComposerText(bodyOf(id));
  }

  const cancelComposer = () => {
    setComposer(undefined);
    setComposerText("");
  };

  /** Turns anything half-written into a comment, so moving on never loses it. */
  function keepWriting() {
    flush();
    const target = composer();
    if (target && composerText().trim()) saveComment(target, composerText().trim());
    else cancelComposer();
    flush();
  }

  const isWriting = () => composer() !== undefined && composerText().trim() !== bodyOf(composer()?.id);

  /** Once the review is sent, what was written or changed too late for it and not copied. */
  const late = () => lateOf(deps.lifecycle(), store.comments);
  /** How many comments closing the tab would lose: before the review is sent, all of them; after,
   * those that came too late for it; and one being written, unless it changes one counted. */
  const unsentCount = () => {
    const kept = deps.lifecycle().run.kind === "sent" ? late() : store.comments;
    const id = composer()?.id;
    return kept.length + (isWriting() && !kept.some((comment) => comment.id === id) ? 1 : 0);
  };
  const hasUnsent = () => unsentCount() > 0;

  /**
   * Whether a comment's lines are no longer in the diff as they were; it is sent as written. Lines
   * the diff has not read (context folded away, after a reload) can't be told apart: not moved.
   */
  function isMoved(comment: Comment) {
    if (!hasLines(comment)) return false;
    const whole = deps.openedByName(comment.file);
    if (whole) return linesOf(whole, comment.start, comment.end).join("\n") !== comment.excerpt.join("\n");
    const file = fileByName(comment.file);
    if (file && !canShow(file, comment.side, comment.start, comment.end)) return false;
    return !isShown(file, comment);
  }

  /** Whether a comment is on lines the diff folds away, unchanged as far as it can tell: it is
   * drawn above its file, with its lines, until they are shown. */
  function isAside(comment: Comment) {
    if (!hasLines(comment) || deps.openedByName(comment.file)) return false;
    const file = fileByName(comment.file);
    return file !== undefined && !canShow(file, comment.side, comment.start, comment.end);
  }

  /**
   * The line the diff shows a comment or its editor under: 0 is above the file's first, for one about
   * the whole file or lines that changed. Undefined when the diff has no place for it, and the sidebar does.
   */
  function lineOf(target: Target, comment?: Comment): number | undefined {
    // A scan, not a memo of them by name: the palette ranks its rows from `ordered`, and reads them
    // in an order that another memo between would upset (Rows.tsx's first match). `ordered`, which
    // places every comment at once, looks them up by name instead, in a map of its own.
    return placeOf(target, comment, (name) => deps.visibleFiles().find((each) => each.name === name));
  }

  /** `lineOf`, with the files shown found by `shown`. */
  function placeOf(
    target: Target,
    comment: Comment | undefined,
    shown: (name: string) => FileDiffMetadata | undefined,
  ): number | undefined {
    // A file without lines on screen (binary, only renamed, or shown as its preview) has nothing
    // to draw one on, but a comment on the whole of it goes under its preview.
    const file = shown(target.file);
    const drawn =
      (file !== undefined &&
        (deps.showsCode(file) || (!hasLines(target) && previewPanes(file).length > 0))) ||
      deps.openedByName(target.file) !== undefined;
    if (!drawn) return undefined;
    const written = comment ?? (target.id ? store.comments.find((each) => each.id === target.id) : undefined);
    if (written && (isMoved(written) || isAside(written))) return 0;
    // Being written on lines the diff folds away (the reader expanded them, then reloaded) goes
    // above the file too, where it can be seen.
    if (
      !written &&
      hasLines(target) &&
      file &&
      "hunks" in file &&
      !canShow(file, target.side, target.start, target.end)
    )
      return 0;
    return target.end;
  }

  /** The comments in the order the diff shows them, global ones first. */
  const ordered = createMemo(() => {
    const order = new Map(
      [...deps.sortedFiles(), ...deps.openedFiles()].map((file, index) => [file.name, index]),
    );
    const at = (comment: Comment) => (isGlobal(comment) ? -1 : (order.get(comment.file) ?? order.size));
    // The files shown by name, once for all the comments, not a scan of them for each; made at
    // the first comment, so with none this reads what it always did.
    let shown: Map<string, FileDiffMetadata> | undefined;
    const lookup = (name: string) => {
      if (!shown) {
        shown = new Map();
        for (const file of deps.visibleFiles()) if (!shown.has(file.name)) shown.set(file.name, file);
      }
      return shown.get(name);
    };
    // Each one's place worked out once, not at every comparison.
    const placed = store.comments.map((comment) => ({
      comment,
      at: at(comment),
      line: placeOf(comment, comment, lookup) ?? comment.end,
    }));
    placed.sort(
      (a, b) =>
        a.at - b.at ||
        a.comment.file.localeCompare(b.comment.file) ||
        a.line - b.line ||
        (a.comment.createdAt ?? 0) - (b.comment.createdAt ?? 0),
    );
    return placed.map(({ comment }) => comment);
  });

  /** Each file's comments in the order the diff shows them, so drawing one file reads only its own. */
  const orderedByFile = createMemo(() => {
    const byFile = new Map<string, Comment[]>();
    for (const comment of ordered()) {
      const list = byFile.get(comment.file);
      if (list) list.push(comment);
      else byFile.set(comment.file, [comment]);
    }
    return byFile;
  });
  const orderedOn = (file: string): readonly Comment[] => orderedByFile().get(file) ?? [];

  /** Writes a comment, or changes one, and returns its id. */
  function saveComment(target: Target, body: string): string | undefined {
    const file = fileByName(target.file);
    const existing = store.comments.some((comment) => comment.id === target.id);
    const id = existing
      ? target.id
      : isGlobal(target) || file || deps.browsedText(target.file)
        ? newId()
        : undefined;
    if (id)
      setStore((s) => {
        const comment = s.comments.find((comment) => comment.id === id);
        if (comment) comment.body = body;
        else
          s.comments.push({
            id,
            file: target.file,
            side: target.side,
            start: target.start,
            end: target.end,
            body,
            excerpt: excerptAt(target),
            // What it was begun on, when it was being written: the review may be another now.
            scope: isGlobal(target) ? undefined : "on" in target ? (target as Composing).on : scopeNote(),
            createdAt: Date.now(),
          });
      });
    cancelComposer();
    deps.remember();
    return id;
  }

  function deleteComments(ids: Iterable<string>) {
    const gone = new Set(ids);
    setStore((s) => {
      for (let index = s.comments.length - 1; index >= 0; index--)
        if (gone.has(s.comments[index]!.id)) s.comments.splice(index, 1);
    });
    if (gone.has(composer()?.id ?? "")) cancelComposer();
    deps.remember();
  }

  /** Deletes a comment and returns what puts it back: only into the run it was written for, so
   * a page that let it go and read another run since never sends it there. Whether it did. */
  function deleteComment(id: string): (() => boolean) | undefined {
    const gone = snapshot(store).comments.find((comment) => comment.id === id);
    if (!gone) return undefined;
    const run = deps.review()?.session;
    deleteComments([id]);
    return () => {
      if (deps.review()?.session !== run) return false;
      setStore((s) => {
        if (!s.comments.some((comment) => comment.id === id)) s.comments.push(gone);
      });
      deps.remember();
      return true;
    };
  }

  return {
    composer,
    compose,
    cancelComposer,
    composerText,
    setComposerText,
    keepWriting,
    isWriting,
    hasUnsent,
    unsentCount,
    late,
    excerptAt,
    commentsOn,
    isMoved,
    isAside,
    lineOf,
    ordered,
    orderedOn,
    saveComment,
    deleteComment,
    deleteComments,
  };
}
