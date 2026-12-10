import { flush } from "solid-js";
import { beforeEach, expect, test, vi } from "vitest";
import type { Change, ReviewResponse, Scope, Stack } from "../../src/protocol.ts";
import {
  bodyOf,
  hasSteps,
  holdsAll,
  lanesOf,
  lineOf,
  listedOf,
  oneUnderReview,
  reachedFrom,
  runBetween,
  startOf,
  stackSummary,
  stepStack,
  underReview,
  unreadable,
  wholeOf,
} from "../stack.ts";
import { $, click, mount, press, settle, unmountAll } from "./dom.tsx";

vi.mock("../diff.ts", () => ({
  createDiffView: () =>
    new Proxy({}, { get: () => () => undefined }) as unknown as import("../diff.ts").DiffView,
}));
vi.mock("../Tree.tsx", () => ({ Tree: () => <div class="tree" />, treeStatus: () => [] }));

const change = (sha: string, parents: string[], more: Partial<Change> = {}): Change => ({
  id: `id-${sha}`,
  short: `${sha}kkkkkk`,
  unique: 1,
  sha,
  parents,
  description: `change ${sha}`,
  author: "ann",
  when: "now",
  bookmarks: [],
  ...more,
});
/** `@` on `b` on `a` on the trunk `t`, a conflict on `b`, and a side branch on `t`. */
const at = change("w", ["b"], { workingCopy: true, description: "" });
const conflict = change("x", ["b"], { conflict: true });
const b = change("b", ["a"], { bookmarks: ["feature"] });
const a = change("a", ["t"], { description: "change a\n\nWhy it is." });
const side = change("s", ["t"]);
const trunk = change("t", ["older"], { bookmarks: ["main"], immutable: true });
const log = [at, conflict, b, a, side, trunk];
const stack: Stack = { base: "main", changes: [at, b, a] };

/** Each row as its lanes: where its node is, and where each line below goes. */
const drawn = (nodes: readonly Change[]) =>
  lanesOf(nodes).rows.map(({ at, below, open }) =>
    [at, ...below.map(({ from, to }) => `${from}>${to}`), ...(open ? ["open"] : [])].join(" "),
  );

test("a graph keeps each line in its lane, and one that meets another joins it at once", () => {
  expect(drawn(log)).toEqual(["0 0>0", "1 0>0 1>0", "0 0>0", "0 0>0", "1 0>0 1>0", "0 open"]);
  expect(lanesOf(log).width).toBe(2);
  // A merge opens a lane for its second parent, which closes where the two meet.
  const merge = [change("m", ["p", "q"]), change("p", ["t"]), change("q", ["t"]), change("t", [])];
  expect(drawn(merge)).toEqual(["0 0>0 0>1", "0 1>1 0>0", "1 0>0 1>0", "0"]);
});

test("a line whose end is further out than another to the same change bends in to it", () => {
  const fork = [change("s", ["t"]), change("x", ["u"]), change("t", ["u"]), change("u", [])];
  expect(drawn(fork)).toEqual(["0 0>0", "1 0>0 1>1", "0 1>0 0>0", "0"]);
});

test("more to come keeps a line open, and few lanes go to lines that end near", () => {
  const all = (nodes: readonly Change[], options: Parameters<typeof lanesOf>[1]) =>
    lanesOf(nodes, options).rows.map(({ at, below, open }) => [at, below.length, open]);
  expect(all([change("a", ["b"])], {})).toEqual([[0, 0, true]]);
  expect(all([change("a", ["b"])], { more: true })).toEqual([[0, 1, false]]);
  // A trunk that merges a branch a row, each from before what is listed.
  const merges = Array.from({ length: 30 }, (_, at) => [
    change(`m${at}`, [`m${at + 1}`, `p${at}`]),
    change(`p${at}`, [`far${at}`]),
  ]).flat();
  expect(lanesOf(merges, { more: true }).width).toBe(31);
  const { rows, width } = lanesOf(merges, { most: 6, more: true });
  expect(width).toBe(4);
  // The trunk goes on through all of them; a branch that finds no lane is cut short at its end.
  expect(rows.filter((_, at) => at % 2 === 0).every(({ at, open }) => at === 0 && !open)).toBe(true);
  expect(rows.at(-1)).toMatchObject({ at: 3, open: true });
});

test("what the base has is all its commit was made on", () => {
  expect([...reachedFrom([side, b, a, trunk], ["a"])].sort()).toEqual(["a", "older", "t"]);
});

test("a run from one change can end at what it was made on and what was made on it", () => {
  expect([...lineOf([at, b, a], "b")].sort()).toEqual(["a", "b", "t", "w"]);
  const fork = [change("x", ["a"]), b, a];
  expect(lineOf(fork, "x").has("b")).toBe(false);
});

test("a run is every change between two, whichever is named first, and none across lines", () => {
  const run = (from: string, to: string) => runBetween(log, from, to).map(({ sha }) => sha);
  expect(run("a", "w")).toEqual(["w", "b", "a"]);
  expect(run("w", "a")).toEqual(["w", "b", "a"]);
  expect(run("b", "b")).toEqual(["b"]);
  expect(run("s", "a")).toEqual([]);
  expect(run("s", "gone")).toEqual([]);
});

test("a run across a merge is all its diff holds, what was merged meanwhile too", () => {
  // `m2` merges `x`, made on `t`, after `m1` merged `y`, made on `r` under it.
  const nodes = [
    change("top", ["m2"]),
    change("m2", ["m1", "x"]),
    change("x", ["t"]),
    change("m1", ["t", "y"]),
    change("y", ["r"]),
    change("t", ["r"]),
    change("r", []),
  ];
  const run = (from: string, to: string) => runBetween(nodes, from, to).map(({ sha }) => sha);
  expect(run("x", "top")).toEqual(["top", "m2", "m1", "y", "x"]);
  expect(run("top", "x")).toEqual(["top", "m2", "m1", "y", "x"]);
  // From a merge on, what it brought in is in the diff, but a merge alone is the one change.
  expect(run("m1", "top")).toEqual(["top", "m2", "x", "y", "m1"]);
  expect(run("m2", "m2")).toEqual(["m2"]);
  expect(run("x", "y")).toEqual([]);
});

test("a run is known whole only where nothing in it goes on past what is listed", () => {
  // `m` merges `x`, made on one not listed yet; `t` has what `y` was made on.
  const nodes = [change("m", ["b", "x"]), change("x", ["far"]), change("b", ["a"]), change("a", ["t"])];
  const known = (from: string, to: string) => holdsAll(nodes, runBetween(nodes, from, to));
  expect(known("a", "b")).toBe(true);
  expect(known("m", "m")).toBe(true);
  expect(known("a", "m")).toBe(false);
  expect(known("x", "m")).toBe(false);
  expect(holdsAll([...nodes, change("far", ["t"])], runBetween(nodes, "a", "m"))).toBe(false);
  const back = [change("m", ["b", "x"]), change("x", ["t"]), change("b", ["a"]), change("a", ["t"])];
  expect(holdsAll(back, runBetween(back, "a", "m"))).toBe(true);
});

test("stepping goes from the whole stack down through its changes and back, past what can't be shown", () => {
  const all: Scope = { kind: "all", base: "main" };
  const of = (one: Change): Scope => ({ kind: "changes", from: one.id, to: one.id, base: "main" });
  const copy: Scope = { kind: "uncommitted", base: "main" };
  expect(stepStack(stack, all, 1)).toEqual(copy);
  expect(stepStack(stack, copy, 1)).toEqual(of(b));
  expect(stepStack(stack, of(b), 1)).toEqual(of(a));
  expect(stepStack(stack, of(a), 1)).toBeUndefined();
  expect(stepStack(stack, copy, -1)).toEqual(all);
  expect(stepStack(stack, all, -1)).toBeUndefined();
  // A run steps from its own ends, and anything else is left for the stack.
  const run: Scope = { kind: "changes", from: b.id, to: at.id };
  expect(stepStack(stack, run, 1)).toEqual(of(a));
  expect(stepStack(stack, { kind: "pr", number: 1 }, 1)).toEqual(all);
  const broken = { ...stack, changes: [at, conflict, { ...b }, a] };
  expect(stepStack(broken, copy, 1)).toEqual(of(b));
});

test("a line that is not the working copy's is whole as the run it is", () => {
  const other: Stack = { base: "main", changes: [change("n", ["m"]), change("m", ["t"])] };
  const whole = { kind: "changes", from: "id-m", to: "id-n", base: "main" } as const;
  expect(wholeOf(stack)).toEqual({ kind: "all", base: "main" });
  expect(wholeOf(other)).toEqual(whole);
  expect(stepStack(other, whole, 1)).toMatchObject({ from: "id-n", to: "id-n" });
  expect(stepStack(other, { ...whole, from: "id-n" }, -1)).toEqual(whole);
  // One change is whole already, and two heads are no one run.
  expect(wholeOf({ base: "main", changes: [side] })).toBeUndefined();
  expect(wholeOf({ base: "main", changes: [change("n", ["m"]), change("o", ["m"]), side] })).toBeUndefined();
  expect(wholeOf({ changes: stack.changes })).toBeUndefined();
});

test("a run that starts before what is listed is the part that is, and never one change", () => {
  const run: Scope = { kind: "changes", from: "gone", to: b.id };
  expect(underReview(stack.changes, run)).toEqual([b, a]);
  expect(oneUnderReview(stack.changes, { ...run, to: a.id })).toBeUndefined();
  expect(oneUnderReview(stack.changes, { ...run, from: a.id, to: a.id })).toEqual(a);
  expect(underReview(stack.changes, { ...run, from: a.id, to: "gone" })).toEqual([]);
});

test("a run picked with Shift starts at the one picked last of those under review, else the oldest", () => {
  const run: Scope = { kind: "changes", from: a.id, to: at.id };
  expect(startOf(stack.changes, run, "b")).toBe("b");
  expect(startOf(stack.changes, run, "s")).toBe("a");
  expect(startOf(stack.changes, { kind: "uncommitted" })).toBe("w");
  // All of the stack is no run, and one from before what is listed has no start to go on from.
  expect(startOf(stack.changes, { kind: "all", base: "main" }, "b")).toBeUndefined();
  expect(startOf(stack.changes, { ...run, from: "gone" })).toBeUndefined();
  expect(startOf(stack.changes, { ...run, from: "gone" }, "b")).toBe("b");
});

test("a change with conflicts, or made on one, says why it can't be shown; on disk it can", () => {
  expect(unreadable(conflict, log)).toContain("It has conflicts");
  expect(unreadable(change("y", ["x"]), log)).toContain("made on a change with conflicts");
  expect(unreadable({ ...at, conflict: true }, log)).toBeUndefined();
  expect(unreadable(b, log)).toBeUndefined();
});

test("the stack is counted to the working copy, not to what is made on it", () => {
  expect(stackSummary(stack, "change")).toBe("3 changes since main");
  const above = change("n", ["w"]);
  expect(stackSummary({ ...stack, changes: [above, ...stack.changes] }, "change")).toBe(
    "3 changes since main",
  );
  expect(stackSummary({ base: "main", changes: [{ ...a, workingCopy: true }] }, "change")).toBe(
    "1 change since main",
  );
});

/** Git's branch: what is uncommitted on `c2` on `c1`, since main. */
const uncommitted = change("uncommitted", ["c2"], {
  id: "uncommitted",
  short: "",
  unique: 0,
  description: "Uncommitted changes",
  author: "",
  when: "",
  workingCopy: true,
});
const c2 = change("c2", ["c1"], { id: "c2", short: "c2c2c2c", bookmarks: ["feature"] });
const c1 = change("c1", ["t"], { id: "c1", short: "c1c1c1c", description: "change c1\n\nWhy it is." });
const branch: Stack = { base: "main", changes: [uncommitted, c2, c1] };
const clean: Stack = { ...branch, changes: [{ ...uncommitted, empty: true }, c2, c1] };

test("Git's uncommitted work heads its commits, is none of them, and goes with the last of it", () => {
  expect(stackSummary(branch, "commit")).toBe("2 commits since main");
  expect(stackSummary({ base: "main", changes: [uncommitted] }, "commit")).toBe("vs main");
  const all: Scope = { kind: "all", base: "main" };
  expect(listedOf(branch, all)).toEqual(branch.changes);
  expect(listedOf(clean, all)).toEqual([c2, c1]);
  // Under review it is still said, though there is nothing in it.
  expect(listedOf(clean, { kind: "uncommitted" })).toEqual(clean.changes);
  const of = (id: string): Scope => ({ kind: "changes", from: id, to: id, base: "main" });
  expect(stepStack(branch, all, 1)).toEqual({ kind: "uncommitted", base: "main" });
  expect(stepStack(clean, all, 1)).toEqual(of("c2"));
  expect(stepStack(clean, of("c2"), -1)).toEqual(all);
  // A commit named on the command line is as much one of them.
  expect(oneUnderReview(branch.changes, { kind: "commits", from: "c1", to: "c1" })).toBe(c1);
  // With no base, the whole is what is uncommitted, though it is nothing.
  const alone: Stack = { changes: clean.changes, more: true };
  expect(listedOf(alone, { kind: "all" })).toEqual(clean.changes);
  expect(stepStack(alone, { kind: "all" }, 1)).toEqual({ kind: "changes", from: "c2", to: "c2" });
});

test("on its base alone a stack has nothing to go through", () => {
  expect(hasSteps(stack)).toBe(true);
  expect(hasSteps({ base: "main", changes: [at], apart: a })).toBe(true);
  expect(hasSteps({ base: "main", changes: [at] })).toBe(false);
  expect(hasSteps({ base: "main", changes: [{ ...at, description: "begun" }] })).toBe(true);
});

test("a description's lines broken at a terminal's width are joined, and no others", () => {
  const body = (text: string) => bodyOf({ description: `title\n\n${text}` });
  const wide = "Attempts and the delay between them, doubled each time.";
  expect(body(`${wide}\nyet: the queue\nis next.`)).toBe(`${wide} yet: the queue\nis next.`);
  for (const kept of ["- a list", "1. a list", "    code", "Signed-off-by: ann", "", "> a quote"])
    expect(body(`${wide}\n${kept}\nend`)).toBe(`${wide}\n${kept}\nend`);
});

const { App } = await import("../App.tsx");
const { state } = await import("../state.ts");
const { preferences } = await import("../settings.ts");
const ui = await import("../ui.ts");

const asked: string[] = [];
let vcs: "git" | "jj" = "jj";
let answered: Stack | undefined = stack;

function reviewOf(url: string): ReviewResponse {
  const params = new URL(url, "http://yin").searchParams;
  const base = params.get("base") ?? undefined;
  const [from, to] = [params.get("from") ?? "", params.get("to") ?? ""];
  const scope: Scope =
    params.get("scope") === "changes"
      ? { kind: "changes", from, to, base }
      : params.get("scope") === "uncommitted"
        ? { kind: "uncommitted", base }
        : params.get("scope") === "pr"
          ? { kind: "pr", number: 1 }
          : { kind: "all", base };
  const name = (id: string) => id.replace("id-", "").padEnd(8, "k");
  const [one, to_] = vcs === "jj" ? ["Change", "::"] : ["Commit", "–"];
  return {
    repository: "demo",
    branch: "feature",
    scope,
    scopeKey: JSON.stringify(scope),
    label:
      scope.kind !== "changes"
        ? "feature vs main"
        : from === to
          ? `${one} ${name(to)}`
          : to === "uncommitted"
            ? `Commits ${name(from)}–HEAD + uncommitted`
            : `${one}s ${name(from)}${to_}${name(to)}`,
    vcs,
    patch: "diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1 +1 @@\n-one\n+two\n",
    session: "run",
    version: 0,
    stack: answered,
  } as ReviewResponse;
}

beforeEach(async () => {
  asked.length = 0;
  vcs = "jj";
  answered = stack;
  ui.setScopeOpen(false);
  ui.setPalette(undefined);
  vi.stubGlobal("fetch", async (url: string) => {
    asked.push(url);
    const body = url.startsWith("/api/review")
      ? reviewOf(url)
      : url.startsWith("/api/changes")
        ? { changes: log }
        : { error: "none" };
    return new Response(JSON.stringify(body), { status: "error" in body ? 500 : 200 });
  });
  mount(() => <App />);
  await settle();
  await state.load({ kind: "all", base: "main" });
  await settle();
  asked.length = 0;
});

const stackRows = () => [...document.querySelectorAll<HTMLButtonElement>(".stack-row")];
const titled = (name: string) =>
  stackRows().find((row) => row.querySelector(".stack-title")!.textContent === name)!;
const current = () =>
  stackRows()
    .filter((row) => row.getAttribute("aria-current") === "true")
    .map((row) => row.querySelector(".stack-title")!.textContent);

test("the stack is under the files: all of it, each change, and the base it is compared with", async () => {
  expect(stackRows().map((row) => row.querySelector(".stack-title")!.textContent)).toEqual([
    "All changes",
    "(no description set)",
    "change b",
    "change a",
    "main",
  ]);
  expect($(".sidebar").lastElementChild).toBe($(".stack"));
  expect(current()).toEqual(["All changes"]);
  expect(document.querySelector(".change-card")).toBeNull();

  await click(titled("change a"));
  expect(asked).toContain("/api/review?scope=changes&from=id-a&to=id-a&base=main");
  expect(current()).toEqual(["change a"]);
  expect($(".change-card .change-body").textContent).toBe("Why it is.");
  // Over the rows, which it then moves none of.
  expect($(".change-card").nextElementSibling).toBe($(".stack-rows"));

  // The working copy is followed as it moves, by no id.
  await click(titled("(no description set)"));
  expect(asked).toContain("/api/review?scope=uncommitted&base=main");
});

test("its list can be dragged shorter or taller, and goes back to its usual height", async () => {
  const grip = () => $('[role="separator"][aria-label="Resize the stack"]');
  const height = () => Number(grip().getAttribute("aria-valuenow"));
  const long = Array.from({ length: 30 }, (_, n) => change(`n${n}`, [n < 29 ? `n${n + 1}` : "t"]));
  const show = async (changes: Change[]) => {
    answered = { base: "main", changes };
    await state.load({ kind: "all", base: "main" });
    await settle();
  };
  try {
    // All of a short one shows, so there is nothing more to open.
    expect(height()).toBe(138);
    expect(grip().getAttribute("aria-valuemax")).toBe("138");
    await press(grip(), "ArrowDown");
    expect(height()).toBe(122);
    expect(preferences.settings.stackHeight).toBe(122);
    // With Alt they step through the stack from there too.
    asked.length = 0;
    await press(grip(), "ArrowDown", { altKey: true, shiftKey: true });
    expect(asked[0]).toContain("scope=uncommitted");
    await press(grip(), "ArrowUp", { altKey: true, shiftKey: true });
    expect(height()).toBe(122);
    // Opened again it is as it was, and the next one is not held to the height of this.
    await press(grip(), "End");
    expect(height()).toBe(138);
    expect(preferences.settings.stackHeight).toBe(0);

    await show(long);
    const usual = Math.floor(innerHeight * 0.32);
    expect(height()).toBe(usual);
    await press(grip(), "PageUp");
    await press(grip(), "PageUp");
    const tall = preferences.settings.stackHeight;
    expect(tall).toBe(usual + 128);
    // A height for a long one leaves no gap under a short one, and waits for the next long one.
    await show(stack.changes);
    expect(height()).toBe(138);
    await show(long);
    expect(height()).toBe(tall);
    expect($(".stack-rows").style.maxHeight).toBe(`${tall}px`);

    grip().dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    await settle();
    expect(height()).toBe(usual);
    expect(preferences.settings.stackHeight).toBe(0);

    // One that makes no sense, in a file edited by hand, is none.
    preferences.update({ stackHeight: -40 });
    await settle();
    expect(height()).toBe(usual);

    await click($(".stack .kind-head"));
    expect(document.querySelector(".stack-resizer")).toBeNull();
    await click($(".stack .kind-head"));
  } finally {
    preferences.reset();
    await settle();
  }
});

test("folded, it stays so in the next review", async () => {
  const head = () => $(".stack .kind-head");
  try {
    await click(head());
    expect(preferences.settings.stackOpen).toBe(false);
    unmountAll();
    mount(() => <App />);
    await settle();
    expect(head().getAttribute("aria-expanded")).toBe("false");
    expect(stackRows()).toHaveLength(0);
    await click(head());
    expect(preferences.settings.stackOpen).toBe(true);
    expect(stackRows()).toHaveLength(5);
  } finally {
    preferences.reset();
    await settle();
  }
});

test("a change the stack has not is said to be apart from it, and moves none of its rows", async () => {
  answered = { ...stack, apart: change("o", ["p"], { immutable: true, description: "an old one" }) };
  await state.load({ kind: "changes", from: "id-o", to: "id-o", base: "main" });
  await settle();
  expect(stackRows().map((row) => row.querySelector(".stack-title")!.textContent)).toEqual([
    "All changes",
    "(no description set)",
    "change b",
    "change a",
    "main",
  ]);
  expect(current()).toEqual([]);
  expect($(".change-card .change-title").textContent).toBe("an old one");
  expect($(".change-card .change-tag").textContent).toBe("already in main");
});

test("a run from before the stack marks the stack's part of it, and is not counted", async () => {
  await state.load({ kind: "changes", from: "id-older", to: "id-b", base: "main" });
  await settle();
  expect(current()).toEqual(["change b", "change a"]);
  expect(document.querySelector(".change-card")).toBeNull();
});

test("with an earlier change being edited, those made on it are told apart from the whole", async () => {
  const editing = { ...a, workingCopy: true };
  answered = { base: "main", changes: [change("n", ["b"]), b, editing] };
  await state.load({ kind: "all", base: "main" });
  await settle();
  expect($(".stack .kind-count").textContent).toBe("1");
  expect([...document.querySelectorAll(".ahead .stack-title")].map((each) => each.textContent)).toEqual([
    "change n",
    "change b",
  ]);
  expect(titled("change b").title).toContain("not in “All changes”");
});

const shiftClick = async (name: string) => {
  titled(name).dispatchEvent(new MouseEvent("click", { bubbles: true, shiftKey: true }));
  await settle();
};
test("Shift takes every change from the one picked last to another, and moves that end again", async () => {
  await click(titled("change b"));
  await shiftClick("change a");
  expect(asked).toContain("/api/review?scope=changes&from=id-a&to=id-b&base=main");
  expect(current()).toEqual(["change b", "change a"]);
  expect($(".stack .kind-count").textContent).toBe("2 of 3");
  await shiftClick("(no description set)");
  expect(current()).toEqual(["(no description set)", "change b"]);
});

/** Presses on one row, passes over others, and lets go, or is stopped, with the rows 26px apart. */
const drag = async (from: string, over: string[], end = "pointerup") => {
  const rows = [...document.querySelectorAll(".stack-rows > li")];
  const laid = vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
    this: Element,
  ) {
    const at = rows.indexOf(this);
    return at < 0 ? new DOMRect(0, -100, 200, 1000) : new DOMRect(0, at * 26, 200, 26);
  });
  const send = (target: EventTarget, type: string, name: string) =>
    target.dispatchEvent(
      new PointerEvent(type, {
        bubbles: true,
        isPrimary: true,
        buttons: 1,
        pointerType: "mouse",
        clientY: rows.indexOf(titled(name).parentElement!) * 26 + 13,
      }),
    );
  send(titled(from), "pointerdown", from);
  for (const name of over) send(window, "pointermove", name);
  flush();
  const shown = [...document.querySelectorAll(".stack-row.ranged .stack-title")].map((e) => e.textContent);
  send(window, end, over.at(-1) ?? from);
  laid.mockRestore();
  await settle();
  return shown;
};
test("dragging over several takes them together, shown before they are let go", async () => {
  expect(await drag("change a", ["change b"])).toEqual(["change b", "change a"]);
  expect(asked).toEqual(["/api/review?scope=changes&from=id-a&to=id-b&base=main"]);
  expect(document.querySelector(".stack-row.ranged")).toBeNull();
  // Back where it began it is a click, and one that is stopped is nothing.
  asked.length = 0;
  expect(await drag("change a", ["change b", "change a"])).toEqual(["change a"]);
  expect(await drag("change a", ["change b"], "pointercancel")).toHaveLength(2);
  expect(asked).toEqual([]);
});

test("the arrows with Alt and Shift step through the stack", async () => {
  const step = (key: string) => press(document.body, key, { altKey: true, shiftKey: true });
  await step("ArrowDown");
  expect(current()).toEqual(["(no description set)"]);
  await step("ArrowDown");
  expect(current()).toEqual(["change b"]);
  await step("ArrowUp");
  await step("ArrowUp");
  expect(current()).toEqual(["All changes"]);
});

test("steps pressed before the last is read go on from it", async () => {
  const step = (key: string) =>
    document.body.dispatchEvent(
      new KeyboardEvent("keydown", { key, altKey: true, shiftKey: true, bubbles: true, cancelable: true }),
    );
  for (const key of ["ArrowDown", "ArrowDown", "ArrowDown", "ArrowUp"]) step(key);
  await settle();
  expect(current()).toEqual(["change b"]);
  expect(asked.at(-1)).toContain("from=id-b&to=id-b");
});

test("comments say which change they are on, as jj names it", async () => {
  await click(titled("change a"));
  state.compose({ file: "a.ts", side: "additions", start: 1, end: 1 });
  flush();
  state.saveComment(state.composer()!, "hello");
  flush();
  expect(state.store.comments.at(-1)!.scope).toBe("change akkkkkkk");
  state.deleteComments(state.store.comments.map((comment) => comment.id));
});

test("where jj can't answer there is no stack, and it goes by commits", async () => {
  answered = undefined;
  await state.load({ kind: "all" });
  await settle();
  expect(stackRows()).toEqual([]);
  expect(ui.labelOf("reviewBranch")).toBe("Review the branch");
  expect(ui.labelOf("reviewUncommitted")).toBe("Review the working copy");
  expect([ui.hasAction("reviewStaged"), ui.hasAction("stackDown")]).toEqual([false, false]);
});

const inGit = async (stack: Stack) => {
  vcs = "git";
  answered = stack;
  await state.load({ kind: "all", base: "main" });
  await settle();
  asked.length = 0;
};
test("Git's commits are stepped through as a stack is, in Git's words, with no panel of them", async () => {
  await inGit(branch);
  expect(document.querySelector(".stack")).toBeNull();
  expect(ui.labelOf("stackDown")).toBe("Older commit");
  expect(ui.labelOf("nextChange")).toBe("Next change");
  expect([ui.hasAction("reviewStaged"), ui.hasAction("stackDown")]).toEqual([true, true]);
  const step = (key: string) => press(document.body, key, { altKey: true, shiftKey: true });
  await step("ArrowDown");
  expect(asked).toContain("/api/review?scope=uncommitted&base=main");
  await step("ArrowDown");
  await step("ArrowDown");
  expect(asked).toContain("/api/review?scope=changes&from=c1&to=c1&base=main");
});

test("comments on several of Git's commits name them as Git does", async () => {
  await inGit(branch);
  const run = async (from: string, to: string) => {
    await state.load({ kind: "changes", from, to, base: "main" });
    await settle();
  };
  await run("c1", "c2");
  const noted = () => {
    state.compose({ file: "a.ts", side: "additions", start: 1, end: 1 });
    flush();
    state.saveComment(state.composer()!, "hello");
    flush();
    return state.store.comments.at(-1)!.scope;
  };
  expect(noted()).toBe("commits c1kkkkkk^..c2kkkkkk");
  await run("c1", "uncommitted");
  expect(noted()).toBe("commits c1kkkkkk^..HEAD and uncommitted changes");
  state.deleteComments(state.store.comments.map((comment) => comment.id));
});
