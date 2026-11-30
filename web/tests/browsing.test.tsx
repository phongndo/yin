import { createRoot, flush } from "solid-js";
import { expect, test, vi } from "vitest";

const reads = new Map<string, number>();
vi.mock("../api.ts", () => ({
  loadUnchanged: async () => [],
  loadUnchangedFile: async (_key: string, name: string) => {
    reads.set(name, (reads.get(name) ?? 0) + 1);
    await new Promise((done) => setTimeout(done, 1));
    return `text of ${name}`;
  },
}));

const { createBrowsing } = await import("../browsing.ts");

const list = Array.from({ length: 300 }, (_, at) => `f${String(at).padStart(3, "0")}`);
const browsing = () =>
  createRoot(() =>
    createBrowsing({
      scopeKey: () => "k",
      loading: () => false,
      turn: () => 0,
      fileByName: () => undefined,
      treePaths: () => list,
      writingOn: () => "f000",
      remember: () => {},
    }),
  );
const settle = () => new Promise((done) => setTimeout(done, 20));

test("two asks for one file while it is read make one request", async () => {
  reads.clear();
  const view = browsing();
  // The file chosen twice, the second ask while the first is read.
  await Promise.all([view.browse("f010"), view.browse("f010")]);
  expect(reads.get("f010")).toBe(1);
  // Pages asked for twice as the reader scrolls, each while the last is read.
  reads.clear();
  view.extendBrowsing("end");
  view.extendBrowsing("end");
  flush();
  await settle();
  for (const name of reads.keys()) expect(reads.get(name), name).toBe(1);
  expect(reads.size).toBeGreaterThan(0);
});

test("a long browse keeps a bounded number of texts, and the one written on", async () => {
  reads.clear();
  const view = browsing();
  await view.browse("f000");
  for (let step = 0; step < 30; step++) {
    view.extendBrowsing("end");
    flush();
    await settle();
  }
  const kept = view.texts();
  expect(kept.size).toBeLessThanOrEqual(80);
  expect(kept.has("f000")).toBe(true);
  // What is on screen is always there to draw.
  for (const item of view.windowItems()) expect(kept.has(item.name)).toBe(true);
});
