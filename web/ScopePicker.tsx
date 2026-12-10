//! Chooses what to review: a view of the working tree against any base
//! branch, one commit or a run of them, or a pull request. Every tab is one
//! list under one search field, and the field keeps focus throughout. Each row
//! is one thing to review, so at most one is checked, save in a run of commits.
//! Commits and pull requests come a page at a time, the next as the list is
//! scrolled or arrowed to its end, and the server searches them all.
//!
//! It is the same for Git and Jujutsu, in the words of each (`terms`). Commits are one graph, from
//! what is not committed yet, through the branch and those beside it, down to the first: the server
//! lists Git's in that order, and Jujutsu's log goes over the history of what it will not rewrite.

import {
  Command,
  CommandEmpty,
  CommandInput,
  CommandList,
  createCommandController,
} from "@ui-sdk/solid/command";
import { Popover, PopoverContent, PopoverTitle, PopoverTrigger } from "@ui-sdk/solid/popover";
import { useAsyncOptions } from "@ui-sdk/solid/async-options";
import { Tabs, TabsIndicator, TabsList, TabsPanel, TabsTab } from "@ui-sdk/solid/tabs";
import { createEffect, createMemo, createSignal, For, Show, untrack } from "solid-js";
import type { Change, Changes, Commit, Mode, Scope, ScopesResponse } from "../src/protocol.ts";
import { loadChanges, loadCommits, loadPullRequests, loadScopes } from "./api.ts";
import { definitionOf, type Action } from "./commands.ts";
import { ChangeId, Gutter, gutterWidth, markOf, rowHeight, Tags, type Mark } from "./Graph.tsx";
import { isPressed, listMotions } from "./hotkeys.ts";
import { Icon } from "./Icon.tsx";
import type { IconName } from "./icons.gen.ts";
import {
  allOf,
  countOf,
  holdsAll,
  isUncommitted,
  lanesOf,
  lineOf,
  oneUnderReview,
  reachedFrom,
  runBetween,
  runScope,
  stackSummary,
  startOf,
  titleOf,
  underReview,
  unreadable,
  type Lanes,
  type Node,
} from "./stack.ts";
import { highlightFirst, rank, Sections, type ListRow } from "./Rows.tsx";
import { search as fuzzy } from "./search.ts";
import { preferences } from "./settings.ts";
import { state } from "./state.ts";
import { sweepable, type Sweep } from "./sweep.ts";
import {
  iconOf,
  lastPicked,
  narrow,
  requests,
  scopeOpen as open,
  scopeTab,
  setLastPicked,
  setScopeOpen as setOpen,
  setScopeTab,
  terms,
  type ScopeTab as Tab,
  touchOnly,
} from "./ui.ts";
import { capitalize, readableError } from "./words.ts";

interface TabInfo {
  value: Tab;
  label: () => string;
  find: () => string;
}
/** The tabs, in the words of the repository's tools: GitLab's are merge requests. */
const tabs: readonly TabInfo[] = [
  { value: "views", label: () => terms().whole, find: () => `Search views and ${terms().refs}` },
  { value: "commits", label: () => `${capitalize(terms().one)}s`, find: () => `Search ${terms().one}s` },
  {
    value: "prs",
    label: () => capitalize(requests().many),
    find: () => `Search open ${requests().many}`,
  },
];
const tabOf = (value: Tab) => tabs.find((shown) => shown.value === value)!;

const views: Array<{ kind: Mode; action: Action; label?: string; hint: string }> = [
  {
    kind: "all",
    action: "reviewBranch",
    hint: "Everything since the base, with uncommitted files",
  },
  {
    kind: "uncommitted",
    action: "reviewUncommitted",
    label: "Uncommitted",
    hint: "Changes not committed yet, untracked files too",
  },
  {
    kind: "staged",
    action: "reviewStaged",
    label: "Staged",
    hint: "What the next commit would hold",
  },
];

/** The views a repository has: Jujutsu has no staging area, and calls the rest its working copy. */
const viewsOf = (jj: boolean) =>
  jj
    ? views
        .filter(({ kind }) => kind !== "staged")
        .map((view) =>
          view.kind === "uncommitted"
            ? { ...view, label: "Working copy", hint: "The working-copy commit, as jj diff shows it" }
            : view,
        )
    : views;

interface Row extends ListRow {
  hint?: string;
  checked: boolean;
  /** Between the two ends of the run of commits being chosen. */
  ranged?: boolean;
  /** Of a change or a commit: its id, and its place in the graph. */
  change?: { short: string; unique: number };
  drawn?: { mark: Mark; lanes?: Lanes; width: number };
  /** Its bookmarks or branches, and what else is marked on it. */
  tagged?: Change | Commit;
  when?: string;
  pick: (extend: boolean) => void;
}

/** A row's height, with a mouse. */
const ROW = 32;
/** As tall as the list gets (`.scope-panel`), until it is laid out and can say. */
const TALLEST = 420;
/** How far from the end the next page is asked for: a few screens, so a scroll meets no wait. */
const AHEAD = 1600;

/** Makes something of each object once, for as long as the object is around. */
function cached<From extends object, To>(make: (from: From) => To): (from: From) => To {
  const made = new WeakMap<From, To>();
  return (from) => {
    if (!made.has(from)) made.set(from, make(from));
    return made.get(from)!;
  };
}

const message = (failure: unknown) => (failure instanceof Error ? failure.message : String(failure));

/**
 * What a search finds a page at a time, through the cursor each page ends with, and the text the
 * shown pages were last found for.
 */
function usePages<Item>(
  load: (
    query: string,
    after: string | undefined,
    signal: AbortSignal,
  ) => Promise<{ items: Item[]; next?: string }>,
) {
  const cursors = new Map<string, string | undefined>();
  const [found, setFound] = createSignal<string>();
  const pages = useAsyncOptions<Item>(
    async (query, { signal, page }) => {
      const key = (at: number) => `${at}\n${query}`;
      if (page === 0) cursors.clear();
      const { items, next } = await load(query.trim(), cursors.get(key(page)), signal);
      // A search typed since replaced this one: what it found is for nothing now.
      if (signal.aborted) throw signal.reason;
      cursors.set(key(page + 1), next);
      setFound(query);
      return { items, hasMore: next !== undefined };
    },
    { debounce: 200 },
  );
  return Object.assign(pages, { found });
}

/** The history as it is gone through, not searched: what a search leaves as it was. */
interface Browsed {
  commits: readonly Commit[];
  more: boolean;
  /** The newest the base has, or Jujutsu will not rewrite. */
  settled: readonly string[];
}

export function ScopePicker() {
  const [tab, setTab] = createSignal<Tab>("views");
  const [query, setQuery] = createSignal("");
  const [scopes, setScopes] = createSignal<ScopesResponse>();
  const [scopesError, setScopesError] = createSignal("");
  // The stack, which came with the review, and Jujutsu's whole log, read as the picker opens.
  const stack = () => state.review()?.stack;
  const hasStack = createMemo(() => stack() !== undefined);
  const [log, setLog] = createSignal<Changes>();
  const [browsed, setBrowsed] = createSignal<Browsed>();
  const history = usePages(async (query, after, signal) => {
    const against = untrack(() => (hasStack() && !jj() ? base() : undefined));
    const { commits, next, settled = [] } = await loadCommits(query, after, signal, against);
    if (!query && !signal.aborted)
      setBrowsed((last) => ({
        commits: after && last ? [...last.commits, ...commits] : commits,
        more: next !== undefined,
        settled: after && last ? last.settled : settled,
      }));
    return { items: commits, next };
  });
  const pulls = usePages((query, after, signal) =>
    loadPullRequests(query, after, signal).then(({ pulls, next }) => ({ items: pulls, next })),
  );
  /** The pages a tab lists; the views are listed here, whole. */
  const pagesOf = (shown: Tab) => (shown === "commits" ? history : shown === "prs" ? pulls : undefined);
  const [highlighted, setHighlighted] = createSignal<string | null>(null);
  // What of the list is in view: a history is drawn only there, however much of it has loaded.
  const [view, setView] = createSignal({ top: 0, height: TALLEST });
  const look = (panel: HTMLElement) =>
    setView({ top: panel.scrollTop, height: panel.clientHeight || TALLEST });
  // One end of a run of commits, while the other is being chosen.
  const [mark, setMark] = createSignal<string>();

  /** Whether commits are drawn as a graph: but for a history whose commits jj could not name. */
  const drawsGraph = createMemo(
    () => hasStack() || !browsed() || browsed()!.commits.some((commit) => commit.change !== undefined),
  );

  const scope = () => state.review()?.scope;
  const jj = () => state.review()?.vcs === "jj";
  // The base last compared against, also while something else is under review. A branch under
  // review says what it is compared with, none included: one it shares no history with is not.
  const base = createMemo<string | undefined>((last) => {
    const review = state.review();
    // Neither of these says what else is compared with what.
    if (review?.stack && review.scope.kind !== "pr" && review.scope.kind !== "commits")
      return review.stack.base;
    return review?.scope.kind === "all" ? review.base : (last ?? review?.stack?.base ?? scopes()?.base);
  });
  const choose = (next: Scope) => {
    setOpen(false);
    void state.load(next);
  };
  const chooseView = (kind: Mode) =>
    choose({ kind, base: kind === "all" || hasStack() ? base() : undefined });

  /** The tabs shown since the picker opened: each lists afresh the first time. */
  let shownSince = new Set<Tab>();

  // The command opens it as well as the button. What it lists is read afresh each time.
  createEffect(open, (shown) => {
    if (!shown) return;
    const kind = untrack(scope)?.kind;
    const first: Tab =
      untrack(scopeTab) ??
      (kind === "pr" ? "prs" : kind === "commits" || kind === "changes" ? "commits" : "views");
    setScopeTab(undefined);
    setTab(first);
    setQuery("");
    setMark(undefined);
    setBrowsed(undefined);
    setScopesError("");
    loadScopes(untrack(base)).then(setScopes, (failure) => setScopesError(message(failure)));
    // Until it answers, and should it not, the stack the review came with is shown.
    if (untrack(hasStack) && untrack(jj))
      loadChanges().then(
        (changes) => setLog(changes),
        () => setLog(undefined),
      );
    shownSince = new Set([first]);
    const pages = pagesOf(first);
    pages?.setQuery("");
    pages?.reload();
  });

  /** Typing searches the tab shown, once it pauses. */
  function search(text: string) {
    setQuery(text);
    pagesOf(tab())?.setQuery(text);
  }

  const searched = createMemo(() => query().trim() !== "");
  /** The log's changes, or the branch's commits with what is not committed yet. */
  const changes = createMemo(() => {
    const listed = ((jj() ? log() : undefined) ?? stack())?.changes ?? [];
    return listed.filter((change) => !(isUncommitted(change) && change.empty));
  });
  /**
   * Those listed over the history, each before what it was made on: until it is there, all of them.
   * Then it has Git's commits, and what Jujutsu will not rewrite, each in its place.
   */
  const over = createMemo(() =>
    browsed() ? changes().filter((change) => (jj() ? !change.immutable : isUncommitted(change))) : changes(),
  );
  const without = (commits: readonly Commit[], listed: readonly Change[]) => {
    const shas = new Set(listed.map((change) => change.sha));
    return commits.filter((commit) => !shas.has(commit.sha));
  };
  const commits = createMemo(() => without(browsed()?.commits ?? [], over()));
  const nodeOf = cached(({ sha, change, parents }: Commit): Node => ({
    id: change?.id ?? sha,
    sha,
    parents,
  }));
  /** All that is listed, in its order: a search lists some of it, and may find what is not there yet. */
  const graphed = createMemo((): Node[] => [...over(), ...commits().map(nodeOf)]);
  const places = createMemo(() => new Map(graphed().map((node, at) => [node.sha, at])));
  const nodes = createMemo((): Node[] => [
    ...graphed(),
    ...(searched() ? history.items.filter((commit) => !places().has(commit.sha)).map(nodeOf) : []),
  ]);
  const reviewed = createMemo(() => new Set(underReview(nodes(), scope()).map((node) => node.sha)));
  // A run being dragged over, from the commit it began at to the last one in line with that.
  const [swept, setSwept] = createSignal<{ from: string; to: string }>();
  /** Where the run being chosen starts. */
  const start = createMemo(() => swept()?.from ?? mark());
  // The run being chosen: to the highlighted commit, unless it is dragged over. With none, the
  // highlight is not read, so moving it does not list and rank every commit again.
  const chosen = createMemo(() => {
    const from = start();
    const to = from && (swept()?.to ?? highlighted()?.replace("commit:", ""));
    return from && to ? runBetween(nodes(), from, to) : [];
  });
  const marked = createMemo(() => new Set(chosen().map((node) => node.sha)));
  /** How many there are, as far as what is listed tells. */
  const countChosen = () => {
    const whole = browsed()?.more === false || holdsAll(nodes(), chosen());
    return `${chosen().length}${whole ? "" : "+"}`;
  };

  /** Reviews the run between two commits, the first picked before the other. */
  function pickRun(first: string, last: string) {
    const run = runBetween(nodes(), first, last);
    // An end may no longer be listed, when a search found the other.
    const end = (sha: string): Node =>
      nodes().find((node) => node.sha === sha) ?? { id: sha, sha, parents: [] };
    const [from, to] = run.length ? [run.at(-1)!, run[0]!] : [end(first), end(last)];
    setLastPicked(first);
    if (hasStack()) choose(runScope(from, to, base()));
    else choose({ kind: "commits", from: from.sha, to: to.sha });
  }
  /**
   * Shift takes every commit from those under review to this one, as beside the files. With none
   * there in one line with it, this is where a run starts, and the next one picked its other end.
   */
  function pickCommit(sha: string, extend: boolean) {
    const started = mark();
    if (started || !extend) return pickRun(started ?? sha, sha);
    const from = startOf(nodes(), scope(), lastPicked());
    if (from && runBetween(nodes(), from, sha).length) pickRun(from, sha);
    else setMark(sha);
  }

  const find = (rows: Row[]) => rank(rows, query());
  /**
   * Rows a server found: all of them, in its order, marked where they match. Until it answers a
   * new search, only those that match it show, so Enter can't take one the last search found.
   */
  const found = (rows: Row[], pages: ReturnType<typeof usePages>) => {
    if (!query().trim()) return rows;
    const matches = new Map(fuzzy(rows, query()).map((match) => [match.entry.id, match.marks]));
    const answered = (pages.found() ?? "").trim() === query().trim();
    return (
      rows
        .filter((row) => answered || matches.has(row.id))
        // Made on the row rather than copied from it, which would ask now for what it says as it is drawn.
        .map((row): Row => Object.assign(Object.create(row) as Row, { marks: matches.get(row.id) }))
    );
  };
  const viewRows = () =>
    viewsOf(jj()).map((view): Row => {
      const { words } = definitionOf(view.action);
      const whole = view.kind === "all";
      const line = stack();
      // On the base itself there is nothing to compare.
      const against =
        !whole || !base() || base() === state.review()?.branch
          ? undefined
          : line && line.base === base()
            ? stackSummary(line, terms().one)
            : `vs ${base()}`;
      return {
        id: `view:${view.kind}`,
        label: view.label ?? terms().whole,
        icon: iconOf(view.action),
        detail: against,
        words: `${words ?? ""} ${against ?? ""}`,
        hint: view.hint,
        keys: preferences.keyText(view.action),
        checked: scope()?.kind === view.kind,
        pick: () => chooseView(view.kind),
      };
    });
  // The base is already what Branch compares against, and a branch has no changes against itself;
  // a bookmark has, where the working copy is past it.
  const branchRows = () =>
    (scopes()?.branches ?? [])
      .filter((branch) => branch !== base() && ((hasStack() && jj()) || branch !== state.review()?.branch))
      .map((branch): Row => ({
        id: `branch:${branch}`,
        label: branch,
        path: true,
        icon: terms().refIcon,
        checked: false,
        pick: () => choose({ kind: "all", base: branch }),
      }));
  const graph = createMemo(() =>
    lanesOf(graphed(), { most: narrow() ? 4 : 8, more: browsed()?.more ?? false }),
  );
  /** What the branch was made on is the base's, however far behind it: all its commits are listed. */
  const madeOn = createMemo(() => {
    const line = stack();
    if (jj() || !line?.base || line.more) return [];
    const own = new Set(line.changes.map((change) => change.sha));
    return line.changes.flatMap((change) => change.parents.filter((parent) => !own.has(parent)));
  });
  const settled = createMemo(() => reachedFrom(graphed(), [...(browsed()?.settled ?? []), ...madeOn()]));
  /** What Git's HEAD is at, which what is not committed yet is made on. */
  const gitHead = createMemo(() => (jj() ? undefined : stack()?.changes.find(isUncommitted)?.parents[0]));
  /** A row's part of the graph. Found rows are out of its order, which leaves no lines to draw. */
  const drawn = (sha: string, mark: Mark): Row["drawn"] => {
    const place = places().get(sha);
    const shown = sha === gitHead() ? "head" : mark;
    if (searched() || place === undefined) return { mark: shown, width: 1 };
    return { mark: shown, lanes: graph().rows[place], width: graph().width };
  };
  /** All in one line with the ${terms().one} a range starts at, while its other end is chosen. */
  const inLine = createMemo(() => {
    const from = start();
    return from !== undefined && places().has(from) ? lineOf(graphed(), from) : undefined;
  });
  /** Why a range can't end at one, if it can't. What is not listed yet may be in line, for all that is known. */
  const apart = (sha: string) =>
    inLine() && places().has(sha) && !inLine()!.has(sha)
      ? `It is not in one line with the ${terms().one} the range starts at.`
      : undefined;
  // Asked by the rows drawn, so moving an end of the run being chosen lists none of them again.
  // A run being chosen takes the place of what is under review.
  const isChecked = (sha: string) =>
    start() === undefined ? reviewed().has(sha) : marked().has(sha) || sha === start();
  const isRanged = (sha: string) => marked().has(sha);
  const changeRows = createMemo(() => {
    return changes().map((change): Row => {
      const why = () => unreadable(change, changes()) ?? apart(change.sha);
      const title = titleOf(change);
      return {
        id: `commit:${change.sha}`,
        label: title,
        icon: "commit",
        get drawn() {
          return drawn(change.sha, markOf(change));
        },
        change: change.short ? change : undefined,
        tagged: change,
        when: change.when,
        words: `${change.description} ${change.author} ${change.bookmarks.join(" ")}`,
        get hint() {
          const by = change.author ? `\n${change.author}, ${change.when}` : "";
          return why() ?? `${title}${by}\nDrag or Shift-click for several`;
        },
        keys: change.workingCopy ? preferences.keyText("reviewUncommitted") : undefined,
        get disabled() {
          return why() !== undefined;
        },
        get checked() {
          return isChecked(change.sha);
        },
        get ranged() {
          return isRanged(change.sha);
        },
        pick: (extend) => pickCommit(change.sha, extend),
      };
    });
  });
  /**
   * The log's changes: those with every word searched for in them, as the server finds the
   * history's, so a loose match here never comes before a good one there. An id matches from its
   * start, and first.
   */
  const foundChanges = () => {
    const rows = changeRows();
    const searched = query().trim().toLowerCase();
    if (!searched) return rows;
    const isNamed = ({ tagged }: Row) =>
      tagged !== undefined && "id" in tagged && [tagged.id, tagged.sha].some((id) => id.startsWith(searched));
    const says = ({ label, words }: Row) => {
      const text = `${label} ${words}`.toLowerCase();
      return searched.split(/\s+/).every((word) => text.includes(word));
    };
    return [...rows.filter(isNamed), ...find(rows.filter((row) => !isNamed(row) && says(row)))];
  };
  // A commit's row is made once, however many pages come after it: what else it depends on it asks
  // as it is drawn.
  const commitRow = cached((commit: Commit): Row => {
    const { sha, short, subject, author, when, change } = commit;
    const title = subject || "(no description set)";
    return {
      id: `commit:${sha}`,
      label: title,
      icon: "commit",
      ...(change ? { change, when, tagged: commit } : { detail: `${short} · ${when}` }),
      words: `${sha} ${change?.id ?? ""} ${author}`,
      get hint() {
        return apart(sha) ?? `${title}\n${author}, ${when}\nDrag or Shift-click for several`;
      },
      get disabled() {
        return apart(sha) !== undefined;
      },
      get drawn() {
        if (!change) return undefined;
        // One a search found past what is listed is most likely as old.
        const old = settled().has(sha) || (!places().has(sha) && !!browsed()?.settled.length);
        return drawn(sha, old ? "immutable" : "change");
      },
      get checked() {
        return isChecked(sha);
      },
      get ranged() {
        return isRanged(sha);
      },
      pick: (extend) => pickCommit(sha, extend),
    };
  });
  /** The changes of the log over the history, as one list. */
  const listedRows = createMemo(() => {
    const rows = new Map(changeRows().map((row) => [row.id, row]));
    return [...over().map((change) => rows.get(`commit:${change.sha}`)!), ...commits().map(commitRow)];
  });
  // What is dragged over, known at once: a signal has it only once the page is drawn again.
  let dragged: { from: string; to: string; among: readonly Node[]; line: ReadonlySet<string> } | undefined;
  const sweep: Sweep = {
    rows: '[data-row^="commit:"]',
    // Found rows are out of the graph's order, so those between two of them are in no run.
    when: () => tab() === "commits" && !searched(),
    over(first, last) {
      const [from, to] = [first, last].map((row) => row.dataset["row"]!.replace("commit:", ""));
      const among = graphed();
      const readable = (sha: string) => {
        const change = changes().find((one) => one.sha === sha);
        return !change || !unreadable(change, changes());
      };
      const [begins, past] = [places().get(from!), places().get(to!)];
      if (begins === undefined || past === undefined || !readable(from!)) return;
      // Made again as a page is added, which the list may be dragged on to.
      if (dragged?.from !== from || dragged?.among !== among)
        dragged = { from: from!, to: from!, among, line: lineOf(among, from!) };
      // Over another branch, the run goes to the last it passed in its own line.
      let at = past;
      while (at !== begins && !(dragged!.line.has(among[at]!.sha) && readable(among[at]!.sha)))
        at += Math.sign(begins - at);
      dragged!.to = among[at]!.sha;
      const ends = { from: from!, to: dragged!.to };
      if (swept()?.from !== ends.from || swept()?.to !== ends.to) setSwept(ends);
    },
    done(taken) {
      const run = dragged;
      dragged = undefined;
      setSwept(undefined);
      if (taken && run && open()) pickRun(run.from, run.to);
    },
  };
  const foundRows = createMemo(() => without(history.items, changes()).map(commitRow));
  const pullRows = () => {
    const current = scope();
    return pulls.items.map((pull): Row => ({
      id: `pull:${pull.number}`,
      label: pull.title,
      icon: requests().icon,
      detail: `${pull.draft ? "Draft · " : ""}${pull.state === "open" ? "" : `${capitalize(pull.state)} · `}${requests().mark}${pull.number} · ${pull.author}`,
      words: `${pull.number} ${pull.author} ${pull.head}`,
      hint: `${pull.title}\n${pull.head} → ${pull.base}`,
      checked: current?.kind === "pr" && current.number === pull.number,
      pick: () => choose({ kind: "pr", number: pull.number }),
    }));
  };
  const branch = () => state.review()?.branch ?? "this branch";
  const sections = createMemo(() => {
    if (!open()) return [];
    const all = {
      views: () => [
        { label: "", rows: find(viewRows()) },
        { label: "Compare against", rows: find(branchRows()) },
      ],
      commits: () =>
        searched()
          ? [
              { label: "", rows: foundChanges() },
              {
                label: drawsGraph() ? "History" : `Found in the history of ${branch()}`,
                rows: found(foundRows(), history),
              },
            ]
          : [{ label: drawsGraph() ? "" : `History of ${branch()}`, rows: listedRows() }],
      prs: () => [{ label: "", rows: found(pullRows(), pulls) }],
    }[tab()]();
    return all.filter(({ rows }) => rows.length);
  });
  /** Every row, for the arrows to go through and the Command to count, drawn or not. */
  const items = createMemo(() =>
    sections().map(({ label, rows }) => ({
      type: "group" as const,
      label,
      items: rows.map((row) => ({ value: row.id, label: row.label, disabled: row.disabled })),
    })),
  );
  const rowOf = (id: string) => sections().flatMap(({ rows }) => rows.filter((row) => row.id === id))[0];

  const pages = () => pagesOf(tab());
  const error = () => {
    const shown = pages();
    return shown ? (shown.status === "error" ? message(shown.error) : "") : scopesError();
  };
  const loading = () => !error() && (pages()?.status === "loading" || (!pages() && !scopes()));
  const empty = () => {
    if (error()) return "";
    if (loading()) return query().trim() ? "Searching…" : "Loading…";
    if (query().trim()) return "Nothing matches.";
    if (tab() === "prs") return `No open ${requests().many}.`;
    return `No ${terms().one}s yet.`;
  };
  const unit = () => terms().one;
  /** Below a list of pages: more on the way, more to load, or the end. */
  const more = () => {
    const shown = pages();
    if (!shown?.items.length || error()) return "";
    if (shown.status === "loading") return "Loading more…";
    if (shown.hasMore) return "more";
    return tab() === "prs"
      ? `No more ${requests().many}.`
      : query().trim()
        ? `No more ${unit()}s match.`
        : `The first ${unit()}.`;
  };

  // Starts on what is under review, and on the best match once each search is answered: never
  // when a page is added below, which the highlight is on its way to.
  const command = createCommandController();
  // A first page is told by its first row; a page added below leaves that as it was.
  const head = () =>
    tab() === "commits"
      ? ((searched() ? history.items : browsed()?.commits)?.[0]?.sha ?? "")
      : String(pulls.items[0]?.number ?? "");
  const listed = createMemo(
    () => `${open()}\n${tab()}\n${query()}\n${pages()?.found() ?? ""}\n${head()}\n${!pages() && !scopes()}`,
  );
  highlightFirst(
    command,
    listed,
    () => {
      const rows = sections().flatMap((section) => section.rows);
      return ((query().trim() ? undefined : rows.find((row) => row.checked)) ?? rows[0])?.id;
    },
    setHighlighted,
  );

  function show(next: Tab) {
    setTab(next);
    setMark(undefined);
    // What it lists follows the search typed on another tab.
    const pages = pagesOf(next);
    if (!pages) return;
    if (!shownSince.has(next)) {
      // Shown the first time since the picker opened: afresh, and at once, not after a pause in typing.
      shownSince.add(next);
      pages.setQuery(query());
      pages.reload();
    } else if (pages.query !== query()) pages.setQuery(query());
  }
  function onKeyDown(event: KeyboardEvent & { currentTarget: HTMLInputElement }) {
    const view = viewsOf(jj()).find(({ action }) => isPressed(event, action));
    const arrow = { ArrowLeft: -1, ArrowRight: 1 }[event.key];
    const modified = event.ctrlKey || event.metaKey || event.altKey || event.shiftKey;
    if (view) chooseView(view.kind);
    else if (arrow && !modified && !event.currentTarget.value) {
      const at = tabs.findIndex(({ value }) => value === tab());
      show(tabs[(at + arrow + tabs.length) % tabs.length]!.value);
    } else if (event.key === "Escape" && mark()) setMark(undefined);
    else return listMotions(event);
    event.preventDefault();
    event.stopPropagation();
  }

  /** What is under review, in a few words: the whole branch or stack, or a change by what it says. */
  const shown = createMemo(
    (): { icon: IconName; label: string; detail?: string; change?: Pick<Change, "short" | "unique"> } => {
      const review = state.review();
      if (!review) return { icon: "branch", label: "Loading" };
      const { scope, stack, label, branch } = review;
      if (scope.kind === "pr") return { icon: requests().icon, label };
      const { whole, wholeIcon, one } = terms();
      // On the base itself there is only what is uncommitted, which its name is said for.
      if (stack?.base && scope.kind === "all")
        return review.vcs === "jj"
          ? { icon: wholeIcon, label: whole, detail: stackSummary(stack, one) }
          : label === branch
            ? { icon: wholeIcon, label }
            : { icon: wholeIcon, label: branch, detail: stackSummary(stack, one) };
      const change = oneUnderReview(allOf(stack), scope);
      if (stack && (scope.kind === "changes" || scope.kind === "commits") && scope.from !== scope.to) {
        // Counted only when all of them are listed.
        const run = underReview(stack.changes, scope);
        const ends = [scope.from, scope.to];
        const counted =
          ends.every((end) => run.some(({ id, sha }) => id === end || sha === end)) &&
          holdsAll(stack.changes, run);
        const ids = label.replace(/^(Change|Commit)s /, "");
        if (counted && isUncommitted(run[0]!))
          return { icon: "commit", label: `${countOf(run, one)} + uncommitted` };
        return { icon: "commit", label: counted ? countOf(run, one) : `${capitalize(one)}s`, detail: ids };
      }
      if (change)
        return {
          icon: isUncommitted(change) ? "pencil" : change.workingCopy ? "at" : "commit",
          label: change.workingCopy && !change.description ? "Working copy" : titleOf(change),
          change: change.short ? change : undefined,
        };
      return { icon: scope.kind === "commits" || scope.kind === "changes" ? "commit" : "branch", label };
    },
  );

  return (
    <Popover open={open()} onOpenChange={setOpen}>
      <PopoverTrigger
        class={{ "scope-trigger": true, "working-copy": ["at", "pencil"].includes(shown().icon) }}
        title={preferences.hint(`${state.review()?.repository ?? ""} · choose what to review`, "scope")}
      >
        <Icon name={shown().icon} />
        <span class="scope-label">{shown().label}</span>
        <Show when={shown().detail}>
          <span class={shown().icon === "commit" ? "change-id" : "scope-detail"}>{shown().detail}</span>
        </Show>
        <Show when={shown().change}>
          {(change) => <ChangeId short={change().short} unique={change().unique} />}
        </Show>
        <Icon name="chevronSm" />
      </PopoverTrigger>
      <PopoverContent
        class={{ "menu scope-menu": true, "with-graph": drawsGraph() }}
        side="bottom"
        align="start"
        sideOffset={6}
        initialFocus="[data-autofocus]"
      >
        <PopoverTitle class="sr-only">Choose what to review</PopoverTitle>
        <Tabs class="scope-body" value={tab()} onValueChange={(value) => value && show(value as Tab)}>
          {/* A click, which focuses the tab, gives focus back to the field: its keys go through what
              the tab lists. Not a tap, which would bring up the keyboard, nor a key on the tab. */}
          <TabsList
            class="segmented scope-tabs"
            aria-label="Review"
            onClick={(event: MouseEvent & { currentTarget: HTMLElement }) => {
              if (event.detail > 0 && !touchOnly())
                event.currentTarget.parentElement!.querySelector("input")?.focus();
            }}
          >
            <TabsIndicator class="segmented-indicator" />
            <For each={tabs}>
              {({ value, label }) => (
                <TabsTab class="segmented-item" value={value}>
                  {label()}
                </TabsTab>
              )}
            </For>
          </TabsList>
          <Command
            class="scope-body"
            items={items()}
            filter={false}
            query={query()}
            onQueryChange={search}
            onValueChange={setHighlighted}
            onAction={(id, { event }) =>
              rowOf(id)?.pick((event as KeyboardEvent | MouseEvent | undefined)?.shiftKey ?? false)
            }
            onLoadMore={() => pagesOf(tab())?.loadMore()}
            controller={command}
            status={loading() ? "loading" : "idle"}
          >
            <div class="palette-search scope-search">
              <Icon name="search" />
              <CommandInput
                class="palette-input"
                data-autofocus
                onKeyDown={onKeyDown}
                aria-label={tabOf(tab()).find()}
                placeholder={tabOf(tab()).find()}
              />
            </div>
            {/* The field has focus, and moves through the list. */}
            {/* It scrolls, not the list in it, which the Command watches for its end. */}
            <TabsPanel
              class={{ "scope-panel": true, sweeping: swept() !== undefined }}
              ref={(panel: HTMLElement) => sweepable(panel, sweep)}
              style={{
                "--gutter": `${gutterWidth(query().trim() || tab() !== "commits" ? 1 : graph().width)}px`,
              }}
              value={tab()}
              tabindex={-1}
              onScroll={(event: Event & { currentTarget: HTMLElement }) => {
                const panel = event.currentTarget;
                look(panel);
                if (panel.scrollTop + panel.clientHeight >= panel.scrollHeight - AHEAD)
                  pagesOf(tab())?.loadMore();
              }}
            >
              <Show when={error()}>
                {/* What to do, in words; the tool's own, whole, on hover. */}
                <p class="menu-error" title={error()}>
                  {readableError(error())}
                </p>
              </Show>
              <CommandEmpty class="menu-empty">{empty()}</CommandEmpty>
              <CommandList aria-label={tabOf(tab()).label()}>
                <Sections
                  sections={sections()}
                  window={{
                    row: rowHeight(ROW),
                    ...view(),
                    kept: [highlighted(), swept() && `commit:${swept()!.from}`].filter(
                      (id) => !!id,
                    ) as string[],
                  }}
                  check="column"
                  title={(row) => row.hint}
                  icon={(row) => (
                    <Show when={row.drawn} fallback={<Icon name={row.icon} />}>
                      {(drawn) => <Gutter {...drawn()} height={rowHeight(ROW)} />}
                    </Show>
                  )}
                  lead={(row) => (
                    <Show when={row.change}>
                      {(change) => (
                        <ChangeId
                          short={change().short}
                          unique={change().unique}
                          letters={narrow() ? 4 : undefined}
                        />
                      )}
                    </Show>
                  )}
                  extra={(row) => (
                    <>
                      <Show when={row.tagged}>
                        {(change) => <Tags change={change()} inGraph={row.drawn?.lanes !== undefined} />}
                      </Show>
                      <Show when={row.when}>
                        <span class="palette-detail change-when">{row.when}</span>
                      </Show>
                    </>
                  )}
                  classes={(row) => ({ ranged: row.ranged ?? false, bookmark: row.id.startsWith("branch:") })}
                />
              </CommandList>
              <Show when={more()}>
                <p class="menu-more">
                  <Show when={more() === "more"} fallback={more()}>
                    <button class="link" type="button" onClick={() => pages()?.loadMore()}>
                      Load more
                    </button>
                  </Show>
                </p>
              </Show>
            </TabsPanel>
            <footer class="palette-foot">
              <span>
                {swept() ? "release to review" : "↵ review"}
                {chosen().length > 1 ? ` ${countChosen()} ${unit()}s` : ""}
              </span>
              <Show when={tab() === "commits" && !start()}>
                <span>⇧↵ {reviewed().size ? "extend the range" : "start a range"}</span>
              </Show>
              <Show when={!swept()}>
                <span>↑↓ move</span>
                <Show when={!query()}>
                  <span>←→ switch</span>
                </Show>
              </Show>
              <span>esc {start() ? "cancel range" : query() ? "clear" : "close"}</span>
              <Show when={tab() === "commits" && !start() && !searched()}>
                <span>drag for several</span>
              </Show>
            </footer>
          </Command>
        </Tabs>
      </PopoverContent>
    </Popover>
  );
}
