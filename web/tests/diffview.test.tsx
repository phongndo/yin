import type { FileDiffMetadata } from "@pierre/diffs";
import { beforeEach, expect, test, vi } from "vitest";

// CodeView itself is not drawn here: what matters is what it is sent.
const sent: Array<Array<{ id: string; version?: number; collapsed?: boolean }>> = [];
const options: Array<Record<string, unknown>> = [];
/** Each selection set, with what it said of its side. */
const selections: Array<{ id: string; side?: string; highlight?: string } | null> = [];
vi.mock("@pierre/diffs", () => ({
  CodeView: class {
    items = new Map<string, { id: string; version?: number; collapsed?: boolean }>();
    setup() {}
    setItems(items: Array<{ id: string; version?: number; collapsed?: boolean }>) {
      sent.push(items);
      this.items = new Map(items.map((item) => [item.id, item]));
    }
    getItem(id: string) {
      return this.items.get(id);
    }
    updateItem(item: { id: string }) {
      this.items.set(item.id, item);
    }
    picked: { id: string; range: { side?: string } } | null = null;
    getSelectedLines() {
      return this.picked;
    }
    setSelectedLines(
      picked: { id: string; range: { side?: string } } | null,
      options?: { activeLineSide?: string },
    ) {
      this.picked = picked;
      selections.push(
        picked && { id: picked.id, side: picked.range.side, highlight: options?.activeLineSide },
      );
    }
    clearSelectedLines() {
      this.picked = null;
      selections.push(null);
    }
    setOptions(next: Record<string, unknown>) {
      options.push(next);
    }
    getScrollTop() {
      return 0;
    }
    getScrollAnchor() {
      return undefined;
    }
    scrollTo() {}
    cleanUp() {}
  },
  i18n: { set() {} },
  resolveThemes: () => Promise.resolve(),
}));
vi.mock("@pierre/diffs/worker", () => ({
  getOrCreateWorkerPoolSingleton: () => ({ setRenderOptions: () => Promise.resolve() }),
}));
vi.mock("@pierre/diffs/worker/worker.js?worker", () => ({ default: class {} }));
// A theme loads when it is first used; here, when the test says.
const loading: Array<() => void> = [];
vi.mock("../themes.ts", () => ({
  useTheme: (name: string) =>
    name.startsWith("slow") ? new Promise<void>((done) => loading.push(done)) : Promise.resolve(),
}));

const { createDiffView } = await import("../diff.ts");

const file = (name: string): FileDiffMetadata =>
  ({
    name,
    type: "change",
    hunks: [{}],
    additionLines: [],
    deletionLines: [],
  }) as unknown as FileDiffMetadata;

/** The notes the page has for a file, as the test sets them. */
let notes: unknown[] = [];
const hooks = {
  annotationsFor: () => notes as never,
  renderNote: () => null,
  renderMedia: () => null,
  previewed: () => false,
  renderHeader: () => null,
  onComment() {},
  onCollapsedChange() {},
  scopeKey: () => "",
};

beforeEach(() => {
  sent.length = 0;
  options.length = 0;
  notes = [];
});

const versions = () => Object.fromEntries(sent.at(-1)!.map((item) => [item.id, item.version]));

test("a file is drawn again only when what it shows, its notes or its fold changed", () => {
  const view = createDiffView(document.createElement("div"), hooks);
  const [a, b] = [file("a.ts"), file("b.ts")];
  view.setFiles([a, b], () => false);
  const first = versions();
  // A filter that hides one file leaves the other alone, and brings it back as it was.
  view.setFiles([a], () => false);
  expect(versions()).toEqual({ "a.ts": first["a.ts"] });
  view.setFiles([a, b], () => false);
  expect(versions()).toEqual(first);
  // Read again, or folded: drawn again.
  view.setFiles([file("a.ts"), b], (name) => name === "b.ts");
  expect(versions()["a.ts"]).toBeGreaterThan(first["a.ts"]!);
  expect(versions()["b.ts"]).toBeGreaterThan(first["b.ts"]!);
  // Many folded at once go in one pass.
  sent.length = 0;
  view.setCollapsedAll(() => true);
  expect(sent).toHaveLength(1);
  expect(sent[0]!.every((item) => item.collapsed)).toBe(true);
  view.destroy();
});

test("the file the reader is at is where Yin last took them, until they move on", () => {
  const view = createDiffView(document.createElement("div"), hooks);
  view.setFiles([file("a.ts"), file("b.ts")], () => false);
  view.scrollToFile("a.ts");
  expect(view.topFile()).toBe("a.ts");
  // Gone on to a line of another file, as a comment opens: that file, not the one chosen before.
  view.scrollToLine("b.ts", 3, "additions");
  expect(view.topFile()).toBe("b.ts");
  // Files drawn again keep it.
  view.setFiles([file("a.ts"), file("b.ts")], () => false);
  expect(view.topFile()).toBe("b.ts");
  view.destroy();
});

test("a key that scrolls the page lets go of the file Yin took the reader to; typing does not", () => {
  const root = document.createElement("div");
  const box = root.appendChild(document.createElement("textarea"));
  document.body.append(root);
  const view = createDiffView(root, hooks);
  view.setFiles([file("a.ts"), file("b.ts")], () => false);
  view.scrollToFile("b.ts");
  const press = (target: EventTarget, key: string) =>
    target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  press(box, " ");
  press(document.body, "PageDown");
  expect(view.topFile()).not.toBe("b.ts");
  view.scrollToFile("b.ts");
  press(box, "PageDown");
  expect(view.topFile()).toBe("b.ts");
  // A key one of Yin's commands is bound to (Next Change on the down arrow) is that command's,
  // which goes on from where the reader was: it scrolls nothing natively.
  const command = (event: KeyboardEvent) => {
    if (event.key === "ArrowDown") event.preventDefault();
  };
  document.addEventListener("keydown", command);
  press(document.body, "ArrowDown");
  expect(view.topFile()).toBe("b.ts");
  document.removeEventListener("keydown", command);
  view.destroy();
  root.remove();
});

test("the lines a comment is about are picked on their own side, and stay picked as notes change", () => {
  const view = createDiffView(document.createElement("div"), hooks);
  view.setFiles([file("a.ts")], () => false);
  selections.length = 0;
  view.select("a.ts", "deletions", 5, 5);
  // Its side alone: split, the new line beside an old one is not about the comment.
  expect(selections).toEqual([{ id: "a.ts", side: "deletions", highlight: "deletions" }]);
  // The same again sends nothing.
  view.select("a.ts", "deletions", 5, 5);
  expect(selections).toHaveLength(1);
  // A note opened on them draws the file anew, which loses them: they are set again.
  notes = [{ lineNumber: 5, side: "deletions", metadata: { kind: "comment", id: "x" } }];
  view.refreshAnnotations();
  expect(selections.slice(1)).toEqual([null, { id: "a.ts", side: "deletions", highlight: "deletions" }]);
  view.destroy();
});

test("settings apply in the order they were chosen, however long a theme takes to load", async () => {
  const view = createDiffView(document.createElement("div"), hooks);
  const settings = (theme: string) => ({
    lightTheme: theme,
    darkTheme: theme,
    colorScheme: "light" as const,
    indicators: "bars" as const,
    wordDiff: false,
    wrap: false,
    lineHeight: 20,
  });
  const slow = view.configure(settings("slow-theme"));
  await view.configure(settings("pierre-light"));
  for (const done of loading) done();
  await slow;
  expect(options.at(-1)!.theme).toEqual({ light: "pierre-light", dark: "pierre-light" });
  view.destroy();
});

test("an SVG opened whole goes as its preview while that is on, and as its code once it is not", () => {
  let previewed = true;
  const view = createDiffView(document.createElement("div"), {
    ...hooks,
    annotationsFor: () => [],
    previewed: () => previewed,
  });
  const contents = '<svg xmlns="http://www.w3.org/2000/svg"/>';
  view.setFiles([{ name: "d.svg", contents, lines: [contents] }, file("a.ts")], () => false);
  const shown = () => sent.at(-1)!.find((item) => item.id === "d.svg") as unknown as Record<string, unknown>;
  expect(shown().type).toBe("diff");
  expect((shown().annotations as Array<{ metadata: { kind: string } }>)[0]!.metadata.kind).toBe("media");
  // CodeView keeps an item's type under its id, so the switch goes with the list, made anew.
  const lists = sent.length;
  previewed = false;
  view.refreshAnnotations();
  expect(sent.length).toBe(lists + 1);
  expect(shown().type).toBe("file");
  previewed = true;
  view.refreshAnnotations();
  expect(shown().type).toBe("diff");
  view.destroy();
});
