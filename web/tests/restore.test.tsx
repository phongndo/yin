// A reload's restore, on its own page: a review is restored once, by the first read.
import { expect, test, vi } from "vitest";
import { mount, settle } from "./dom.tsx";

vi.mock("../diff.ts", () => ({
  createDiffView: () =>
    new Proxy({}, { get: () => () => undefined }) as unknown as import("../diff.ts").DiffView,
}));
vi.mock("../Tree.tsx", () => ({ Tree: () => <div class="tree" />, treeStatus: () => [] }));

const { App } = await import("../App.tsx");
const { state } = await import("../state.ts");

const review = {
  repository: "demo",
  branch: "feature",
  scope: { kind: "all" },
  scopeKey: "k",
  label: "feature vs main",
  patch: "diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1 +1 @@\n-x\n+y\n",
  session: "run",
  read: 0,
};
let { promise: fileHeld, resolve: letFileGo } = Promise.withResolvers<void>();
let reviewFails = false;

vi.stubGlobal("fetch", async (url: string) => {
  if (url.startsWith("/api/review"))
    return reviewFails
      ? new Response('{"error":"Not now."}', { status: 500 })
      : new Response(JSON.stringify(review));
  if (url.startsWith("/api/unchanged/file?")) {
    await fileHeld;
    return new Response("kept\n");
  }
  if (url.startsWith("/api/unchanged?")) return new Response(JSON.stringify(["a.ts", "notes.md"]));
  return new Response("{}");
});

const saved = () => JSON.parse(sessionStorage.getItem("yin:run") ?? "{}");

test("the file a reload was browsing stays saved while it is read again, until it shows", async () => {
  sessionStorage.setItem("yin:run", JSON.stringify({ comments: [], viewed: {}, browsing: "notes.md" }));
  mount(() => <App />);
  await settle();
  expect(state.review()?.session).toBe("run");
  // Still being read: reloaded again now, the page would still find where it was.
  expect(saved().browsing).toBe("notes.md");
  letFileGo();
  await settle();
  expect(state.browsing()).toBe("notes.md");
  expect(saved().browsing).toBe("notes.md");
  // And what the reader does then is what stays.
  state.stopBrowsing();
  await settle();
  expect(saved().browsing).toBeUndefined();
});

test("a file still to show again gives way to what the reader chooses, whatever became of the read", async () => {
  await state.browse("notes.md");
  ({ promise: fileHeld, resolve: letFileGo } = Promise.withResolvers<void>());
  // Read again: the file is read again too, and is held.
  await state.load();
  await settle();
  expect(saved().browsing).toBe("notes.md");
  // Read once more, and that read fails, with the file still to show.
  reviewFails = true;
  await state.load();
  await settle();
  expect(state.failure()).toBe("Not now.");
  // The reader goes back to the review: that is where they are, also after a reload.
  state.stopBrowsing();
  await settle();
  expect(saved().browsing).toBeUndefined();
  letFileGo();
  await settle();
  expect(saved().browsing).toBeUndefined();
});
