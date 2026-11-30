import type { FileDiffMetadata } from "@pierre/diffs";
import { beforeEach, expect, test, vi } from "vitest";

// CodeView itself is not drawn here: what matters is what it is sent.
const sent: Array<Array<{ id: string; version?: number; collapsed?: boolean }>> = [];
const options: Array<Record<string, unknown>> = [];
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
    setOptions(next: Record<string, unknown>) {
      options.push(next);
    }
    getScrollTop() {
      return 0;
    }
    getScrollAnchor() {
      return undefined;
    }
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

const hooks = {
  annotationsFor: () => [],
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
