import { createSignal } from "solid-js";
import { expect, test, vi } from "vitest";
import { Tree } from "../Tree.tsx";
import { mount, settle } from "./dom.tsx";

/** The rows of the tree drawn, inside the shadow root it draws them in. */
async function rows(paths: string[]) {
  mount(() => <Tree paths={paths} status={[]} expansion="open" onOpen={() => {}} />);
  await settle(50);
  const host = [...document.querySelectorAll(".tree *")].find((element) => element.shadowRoot);
  return [...(host?.shadowRoot?.querySelectorAll<HTMLElement>("[data-type=item]") ?? [])];
}

const visible = (row: HTMLElement) =>
  [...row.querySelectorAll("[data-truncate-content=visible]")].map((text) => text.textContent);

test("a name cut in the middle keeps its last word with the extension", async () => {
  const found = await rows(["test/max-backedge-taken-count-guard-info-switch.ll", "lib/ScalarEvolution.cpp"]);
  const row = (name: string) => found.find((row) => row.getAttribute("aria-label") === name)!;
  expect(visible(row("max-backedge-taken-count-guard-info-switch.ll"))).toEqual([
    "max-backedge-taken-count-guard-info-",
    "switch.ll",
  ]);
  expect(visible(row("ScalarEvolution.cpp"))).toEqual(["Scalar", "Evolution.cpp"]);
});

test("a run of four folders or more keeps its ends, the ones between one piece", async () => {
  const found = await rows(["clang/test/CodeGen/RISCV/policy/vadd.c", "llvm/lib/Analysis/a.cpp"]);
  const row = (label: string) => found.find((row) => row.getAttribute("aria-label") === label)!;
  const long = row("clang / test / CodeGen / RISCV / policy");
  expect(long.querySelector("[data-item-flattened-between]")!.textContent).toContain(
    "test / CodeGen / RISCV",
  );
  expect(visible(long)).toEqual(["clang", "test / CodeGen / RISCV", "policy"]);
  // Three are each their own, given way in order by the page's styles.
  expect(row("llvm / lib / Analysis").querySelector("[data-item-flattened-between]")).toBeNull();
});

test("a clipped row shows its whole path when the pointer comes to it, a whole one none", async () => {
  const found = await rows(["lib/Transforms/Scalar/LoopStrengthReduce.cpp", "lib/Transforms/Scalar/a.cpp"]);
  const row = (name: string) => found.find((row) => row.getAttribute("aria-label") === name)!;
  // Nothing is laid out here: the long name is made wider than its room.
  for (const text of row("LoopStrengthReduce.cpp").querySelectorAll("[data-truncate-content=visible]")) {
    Object.defineProperty(text, "scrollWidth", { value: 120 });
    Object.defineProperty(text, "clientWidth", { value: 40 });
  }
  const point = (target: HTMLElement) =>
    target.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, composed: true }));
  point(row("LoopStrengthReduce.cpp"));
  expect(row("LoopStrengthReduce.cpp").title).toBe("lib/Transforms/Scalar/LoopStrengthReduce.cpp");
  point(row("a.cpp"));
  expect(row("a.cpp").hasAttribute("title")).toBe(false);
});

test("a search that keeps how the tree looks keeps the tree", async () => {
  const [query, setQuery] = createSignal("");
  mount(() => (
    <Tree
      paths={["src/a.ts", "src/b.ts", "docs/c.md"]}
      status={[]}
      // As the sidebar's: read through the query, though most letters change nothing.
      expansion={query() === "never" ? "open" : "closed"}
      onOpen={() => {}}
    />
  ));
  await settle(50);
  const host = () => [...document.querySelectorAll(".tree *")].find((element) => element.shadowRoot)!;
  const first = host();
  setQuery("s");
  await settle(50);
  setQuery("sr");
  await settle(50);
  expect(host()).toBe(first);
});

test("a file marked viewed is ticked in its row, and one marked later too", async () => {
  const [viewed, setViewed] = createSignal<ReadonlySet<string>>(new Set(["src/a.ts"]));
  mount(() => (
    <Tree paths={["src/a.ts", "src/b.ts"]} status={[]} expansion="open" viewed={viewed()} onOpen={() => {}} />
  ));
  await settle(50);
  const row = (name: string) =>
    [
      ...([...document.querySelectorAll(".tree *")]
        .find((element) => element.shadowRoot)
        ?.shadowRoot?.querySelectorAll<HTMLElement>("[data-type=item]") ?? []),
    ].find((item) => item.getAttribute("aria-label") === name)!;
  expect(row("a.ts").textContent).toContain("✓");
  expect(row("b.ts").textContent).not.toContain("✓");
  setViewed(new Set(["src/a.ts", "src/b.ts"]));
  await settle(50);
  expect(row("b.ts").textContent).toContain("✓");
});

// patches/@pierre…trees: nothing is laid out here, so the list and the tree say where they are.
test("a tree as tall as its rows draws those near what its list shows, and its keys scroll the list", async () => {
  const paths = Array.from({ length: 1000 }, (_, at) => `f${String(at).padStart(4, "0")}.ts`);
  // Whatever is observed is near the screen.
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      constructor(readonly tell: (entries: object[]) => void) {}
      observe() {
        queueMicrotask(() => this.tell([{ isIntersecting: true }]));
      }
      disconnect() {}
    },
  );
  mount(() => (
    <div class="side-body">
      <Tree paths={paths} status={[]} expansion="open" fit onOpen={() => {}} />
    </div>
  ));
  const list = document.querySelector<HTMLElement>(".side-body")!;
  const box = (top: number, height: number) => ({
    top,
    bottom: top + height,
    height,
    left: 0,
    right: 200,
    width: 200,
  });
  const measured = Element.prototype.getBoundingClientRect;
  // The tree starts 100px down the list, which is 480px tall.
  Element.prototype.getBoundingClientRect = function (this: Element) {
    if (this === list) return box(0, 480) as DOMRect;
    if (this.matches("[data-file-tree-virtualized-scroll]"))
      return box(100 - list.scrollTop, 24_000) as DOMRect;
    return measured.call(this);
  };
  try {
    await settle(50);
    const root = [...document.querySelectorAll(".tree *")].find((element) => element.shadowRoot)!.shadowRoot!;
    const drawn = () =>
      [...root.querySelectorAll<HTMLElement>("[data-type=item]:not([data-item-parked=true])")].map((row) =>
        paths.indexOf(row.dataset.itemPath!),
      );
    const scrollTo = async (top: number) => {
      list.scrollTop = top;
      list.dispatchEvent(new Event("scroll"));
      await settle(20);
    };
    await scrollTo(1);
    expect(drawn()[0]).toBe(0);
    expect(drawn().length).toBeLessThan(60);
    const height = Number.parseFloat(root.querySelector<HTMLElement>("[data-type=item]")!.style.minHeight);
    await scrollTo(100 + 500 * height);
    // Rows 500 to 519 are on screen: those, and some past each end.
    expect(drawn()).toContain(500 - 5);
    expect(drawn()).toContain(500 + Math.ceil(480 / height) + 5);
    expect(drawn().length).toBeLessThan(60);
    expect(drawn()).toEqual(drawn().toSorted((a, b) => a - b));
    // The last row, by its key: the list goes to it.
    root.querySelector<HTMLElement>("[data-type=item]:not([data-item-parked=true])")!.focus();
    root.activeElement!.dispatchEvent(
      new KeyboardEvent("keydown", { key: "End", bubbles: true, composed: true }),
    );
    await settle(50);
    expect(list.scrollTop).toBe(100 + 1000 * height - 480);
    expect((root.activeElement as HTMLElement).dataset.itemPath).toBe(paths.at(-1));
  } finally {
    Element.prototype.getBoundingClientRect = measured;
    vi.unstubAllGlobals();
  }
});
