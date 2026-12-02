//! Browsing: files of the repository shown in place of the review, a window of the tree's files
//! from the one chosen on, that grows as the reader scrolls. The texts of unchanged ones are read
//! as it does, and kept plain, like the parsed diff.

import type { FileDiffMetadata } from "@pierre/diffs";
import { createMemo, createSignal, flush } from "solid-js";
import { loadUnchanged, loadUnchangedFile } from "./api.ts";
import type { OpenedFile } from "./files.ts";

/** Files added to the window at a time, and the most it holds. */
const page = 8;
const most = page * 5;
/** The most texts kept: the window's, and as many again off it, for a reader scrolling back. */
const keptTexts = most * 2;

/** A file read whole. Its last newline ends its last line and starts none, as a diff counts it. */
const opened = (name: string, contents: string): OpenedFile => {
  const lines = contents.split("\n");
  if (lines.length > 1 && lines.at(-1) === "") lines.pop();
  return { name, contents, lines };
};

export function createBrowsing(deps: {
  /** The review's key, to read its files by. */
  scopeKey: () => string;
  /** Whether a review is being read, which no answer about the last one may land in. */
  loading: () => boolean;
  /** Counts reads of the review, so what was asked of an older one is let go. */
  turn: () => number;
  fileByName: (name: string) => FileDiffMetadata | undefined;
  treePaths: () => readonly string[];
  /** A file whose text must stay: what is being written on. */
  writingOn: () => string | undefined;
  remember: () => void;
}) {
  const { fileByName, treePaths } = deps;
  const [browsing, setBrowsing] = createSignal<string>();
  const [shownPaths, setShownPaths] = createSignal<readonly string[]>([]);
  const [texts, setTexts] = createSignal<ReadonlyMap<string, OpenedFile>>(new Map());
  /** Files that could not be read, which the window passes over. */
  let unreadable = new Set<string>();
  /** Reads under way, so two asks for one file make one request. */
  let reading = new Map<string, Promise<string>>();
  // Every file the review leaves alone, read the first time something browses or searches them.
  const [catalog, setCatalog] = createSignal<readonly string[] | Error>();
  let cataloging: Promise<void> | undefined;
  // Counts files chosen to browse, so only the last one chosen is shown.
  let picks = 0;
  /** The first of the files being read to show above the window. */
  let prepending: string | undefined;

  /** Whether the page shows files of the repository rather than the review. */
  const isBrowsing = () => browsing() !== undefined;
  /** The window's files on screen, in order: a changed one as its diff, another whole once read. */
  const windowItems = createMemo(() =>
    [...new Set(shownPaths())].flatMap((name): Array<FileDiffMetadata | OpenedFile> => {
      const diff = fileByName(name);
      if (diff) return [diff];
      const text = texts().get(name);
      return text ? [text] : [];
    }),
  );
  /** The unchanged files on screen. */
  const openedFiles = createMemo((): OpenedFile[] =>
    isBrowsing() ? windowItems().filter((item): item is OpenedFile => "contents" in item) : [],
  );
  const openedByName = (name: string) => openedFiles().find((file) => file.name === name);
  /** The text of an unchanged file read while browsing, on screen or not, to quote and keep comments on. */
  const browsedText = (name: string) => (fileByName(name) ? undefined : texts().get(name));

  /** Forgets what was read for the last review. */
  function reset() {
    setCatalog(undefined);
    cataloging = undefined;
    setTexts(new Map());
    unreadable = new Set();
    reading = new Map();
  }

  /** Reads the files the review leaves alone, once per review. */
  function readCatalog(): Promise<void> {
    const key = deps.scopeKey();
    if (!key || catalog() !== undefined) return Promise.resolve();
    if (cataloging) return cataloging;
    // Its answer is for the review it was asked of: one read since, or a reset, has the say.
    const mine: Promise<void> = loadUnchanged(key)
      .catch((error: unknown) => (error instanceof Error ? error : new Error(String(error))))
      .then((result) => {
        if (cataloging !== mine || key !== deps.scopeKey()) return;
        cataloging = undefined;
        setCatalog(result);
        flush();
      });
    cataloging = mine;
    return mine;
  }

  /** One file's contents, read once however many ask for it at a time; rejects as the read does. */
  function fetchText(name: string): Promise<string> {
    const known = reading.get(name);
    if (known) return known;
    const asked = reading;
    const read = loadUnchangedFile(deps.scopeKey(), name);
    asked.set(name, read);
    void read.finally(() => asked.delete(name)).catch(() => {});
    return read;
  }

  /** One file's text, or none when it can't be read, which is then passed over. */
  function readText(name: string): Promise<OpenedFile | undefined> {
    const failed = unreadable;
    return fetchText(name).then(
      (contents) => opened(name, contents),
      () => void failed.add(name),
    );
  }

  /**
   * Keeps what was read, and lets the texts farthest from the window go: a long browse would
   * otherwise hold every file it passed. The window's own, and the one written on, stay.
   */
  function keep(read: ReadonlyArray<OpenedFile | undefined>, coming: readonly string[]) {
    setTexts((current) => {
      const next = new Map(current);
      for (const file of read) if (file) next.set(file.name, file);
      if (next.size <= keptTexts) return next;
      // The page about to show stays whole, those of it read before too: it is not in the
      // window yet, and a text let go now would leave a hole there.
      const stays = new Set([...shownPaths(), ...coming]);
      const writing = deps.writingOn();
      if (writing) stays.add(writing);
      // The oldest read go first.
      for (const name of next.keys()) {
        if (next.size <= keptTexts) break;
        if (!stays.has(name)) next.delete(name);
      }
      return next;
    });
  }

  /** Reads the texts of unchanged files about to show; one that can't be read is passed over. */
  async function readTexts(names: readonly string[], wanted: () => boolean) {
    // The review's own: a load starts another, which a late failure must not mark.
    const failed = unreadable;
    const missing = names.filter((name) => !fileByName(name) && !texts().has(name) && !failed.has(name));
    if (!missing.length) return;
    const read = await Promise.all(missing.map(readText));
    if (!wanted()) return;
    keep(read, names);
  }

  /** Shows the review again, in place of the files browsed. */
  function stopBrowsing() {
    picks++; // A file still being read is no longer wanted.
    setBrowsing(undefined);
    setShownPaths([]);
    deps.remember();
  }

  /**
   * Shows files in place of the review, from this one on in the tree's order: a changed one
   * as its diff, another whole. "superseded" when something else was chosen meanwhile, which
   * has the say, even over a failed read; "loading" when the review is being read again.
   * Throws when the file can't be read.
   */
  async function browse(name: string): Promise<"shown" | "superseded" | "loading"> {
    const turn = deps.turn();
    const pick = ++picks;
    const wanted = () => turn === deps.turn() && pick === picks;
    const outcome = () => (!wanted() ? "superseded" : deps.loading() ? "loading" : undefined);
    if (!fileByName(name) && !texts().has(name)) {
      let contents: string;
      try {
        contents = await fetchText(name);
      } catch (error) {
        if (!wanted()) return "superseded";
        throw error;
      }
      const ended = outcome();
      if (ended) return ended;
      keep([opened(name, contents)], [name]);
      // In place before the files around it are asked for, which it is one of.
      flush();
    }
    // The files around it come too, before and after, read before they show so nothing
    // moves under the reader; the page opens on the file chosen.
    const around = () => {
      const list = treePaths();
      const at = list.indexOf(name);
      return at < 0 ? [name] : list.slice(Math.max(0, at - page), at + page);
    };
    await readTexts(around(), wanted);
    const ended = outcome();
    if (ended) return ended;
    // As the tree lists them now: a filter may have changed while they were read.
    const shown = around();
    setShownPaths(shown);
    setBrowsing(name);
    deps.remember();
    void readTexts(shown, wanted);
    return "shown";
  }

  /** Adds the tree's next files below the window, or the ones before it above. */
  function extendBrowsing(edge: "start" | "end") {
    if (!isBrowsing()) return;
    const list = treePaths();
    const shown = shownPaths();
    const pick = picks;
    const wanted = () => pick === picks;
    if (edge === "end") {
      const last = list.indexOf(shown.at(-1) ?? "");
      const more = last < 0 ? [] : list.slice(last + 1, last + 1 + page);
      if (!more.length) return;
      // The window keeps a few pages; the farthest go as more come.
      setShownPaths([...shown, ...more].slice(-most));
      void readTexts(more, wanted);
    } else {
      const first = list.indexOf(shown[0] ?? "");
      const more = first <= 0 ? [] : list.slice(Math.max(0, first - page), first);
      if (!more.length) return;
      // Read before they show, so what is above does not grow under the reader one file at a
      // time; not if the list changed meanwhile, which made the window again.
      // Nor twice: several scrolls ask for the same files while they are read.
      if (prepending === more[0]) return;
      prepending = more[0];
      void readTexts(more, wanted).then(() => {
        prepending = undefined;
        if (wanted() && treePaths() === list && shownPaths()[0] === shown[0])
          setShownPaths((current) => [...more, ...current].slice(0, most));
      });
    }
  }

  /**
   * A filter that changes while browsing keeps the files it still lists, from the first of them
   * on, and whatever it lists between them: the window is always a run of the tree's files.
   */
  function follow(list: readonly string[]) {
    if (!isBrowsing()) return;
    const listed = new Set(list);
    const shown = shownPaths();
    const kept = shown.filter((name) => listed.has(name));
    const first = kept[0] ?? list[0];
    if (first === undefined) {
      setShownPaths([]);
      return;
    }
    const at = list.indexOf(first);
    const last = kept.length ? list.indexOf(kept.at(-1)!) : at;
    const next = list.slice(at, Math.max(at + page, last + 1));
    if (next.length === shown.length && next.every((name, index) => name === shown[index])) return;
    setShownPaths(next);
    const pick = picks;
    void readTexts(next, () => pick === picks);
  }

  return {
    browsing,
    isBrowsing,
    browse,
    stopBrowsing,
    extendBrowsing,
    follow,
    windowItems,
    openedFiles,
    openedByName,
    browsedText,
    texts,
    catalog,
    readCatalog,
    reset,
  };
}
