// Finishing a review, and what the page does around it. Each test has a page of its own: the state
// is made when its module loads, so every test loads it again, and none leans on what one before it
// left behind.
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import html from "../index.html?raw";
import { $ } from "./dom.tsx";

vi.mock("../diff.ts", () => ({
  createDiffView: () =>
    new Proxy({}, { get: () => () => undefined }) as unknown as import("../diff.ts").DiffView,
}));
vi.mock("../Tree.tsx", () => ({ Tree: () => <div class="tree" />, treeStatus: () => [] }));

/** A promise and what settles it, to hold a request until a test lets it go. */
function deferred() {
  let release!: () => void;
  const promise = new Promise<void>((resolve) => (release = resolve));
  return { promise, release };
}

const patchOf = (file: string) =>
  `diff --git a/${file} b/${file}\n--- a/${file}\n+++ b/${file}\n@@ -1 +1 @@\n-x\n+y\n`;
let review: Record<string, unknown>;
let reviewHeld: Promise<void> | undefined;
let submitHeld: Promise<void> | undefined;
let settingsHeld: Promise<void> | undefined;
let unchangedHeld: Promise<void> | undefined;
let submitted: { comments: { body: string; scope?: string }[]; session: string }[];
let reads: string[];
let submitFails: boolean;
/** Commits that are gone: no scope that names one can be read. */
let gone: string[];

beforeEach(() => {
  review = {
    repository: "demo",
    branch: "feature",
    scope: { kind: "all" },
    scopeKey: "k",
    label: "feature vs main",
    patch: patchOf("a.ts"),
    session: "run",
    read: 0,
  };
  reviewHeld = submitHeld = settingsHeld = unchangedHeld = undefined;
  submitted = [];
  reads = [];
  submitFails = false;
  gone = [];
  delete window.__YIN_REVIEW__;
  sessionStorage.clear();
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url.startsWith("/api/review")) {
      reads.push(url);
      await reviewHeld;
      // As the server does: what is asked for, unless another run was asked.
      const {
        scope: kind,
        session = review.session,
        ...rest
      } = Object.fromEntries(new URL(url, "http://page").searchParams);
      if (!kind || session !== review.session) return new Response(JSON.stringify(review));
      if (gone.includes(rest.from!)) return new Response('{"error":"Unknown commit."}', { status: 422 });
      return new Response(JSON.stringify({ ...review, scope: { kind, ...rest }, scopeKey: url }));
    }
    if (url === "/api/submit") {
      await submitHeld;
      submitted.push(JSON.parse(String(init?.body)));
      return submitFails ? new Response('{"error":"Not now."}', { status: 500 }) : new Response("{}");
    }
    if (url.startsWith("/api/unchanged?")) {
      const key = new URL(url, "http://page").searchParams.get("key");
      await unchangedHeld;
      return new Response(JSON.stringify([`left alone by ${key}`]));
    }
    if (url.startsWith("/api/settings") && init?.method === "PUT") await settingsHeld;
    return new Response("{}");
  });
});

// Solid, and what mounts with it, come with each page: one page's must not drive another's.
let settle: (ms?: number) => Promise<void>;
let flush: () => void;
let unmount = () => {};

afterEach(() => {
  unmount();
  vi.restoreAllMocks();
});

/** A page of its own: its modules loaded afresh, mounted, its first read held until `read`. */
async function open({ held = false } = {}) {
  vi.resetModules();
  const first = deferred();
  if (held) reviewHeld = first.promise;
  const dom = await import("./dom.tsx");
  ({ flush } = await import("solid-js"));
  ({ settle } = dom);
  unmount = dom.unmountAll;
  const { mount } = dom;
  const { App } = await import("../App.tsx");
  const { state, globalTarget } = await import("../state.ts");
  const { preferences } = await import("../settings.ts");
  mount(() => <App />);
  await settle();
  const write = async (body: string) => {
    state.saveComment(globalTarget, body);
    flush();
    await settle();
  };
  const read = async () => {
    first.release();
    reviewHeld = undefined;
    await settle();
  };
  /** The page's stream: what the server says to it. */
  const stream = () => (globalThis.EventSource as unknown as { last: EventTarget }).last;
  const say = async (name: string, data?: string) => {
    stream().dispatchEvent(data === undefined ? new Event(name) : new MessageEvent(name, { data }));
    await settle();
  };
  const finishButton = () =>
    [...document.querySelectorAll("button")].find((e) => e.textContent?.startsWith("Finish"))!;
  return { state, globalTarget, preferences, write, read, say, finishButton };
}

test("comments kept over a reload join those written while the review was read again", async () => {
  sessionStorage.setItem(
    "yin:run",
    JSON.stringify({
      comments: [
        {
          id: "kept",
          file: "",
          side: "additions",
          start: 0,
          end: 0,
          body: "from before the reload",
          excerpt: [],
        },
      ],
      viewed: {},
    }),
  );
  const page = await open({ held: true });
  // Written while "Reading changes…" shows.
  await page.write("while it was read");
  await page.read();
  expect(page.state.review()?.session).toBe("run");
  const bodies = (list: { body: string }[]) => list.map((comment) => comment.body).sort();
  expect(bodies(page.state.store.comments)).toEqual(["from before the reload", "while it was read"]);
  // Saved too, so another reload keeps both.
  expect(bodies(JSON.parse(sessionStorage.getItem("yin:run")!).comments)).toEqual([
    "from before the reload",
    "while it was read",
  ]);
});

/** What index.html does before any script loads. */
const early = () => new Function(html.match(/<script>([^]*?)<\/script>/)![1]!)();
const run = { kind: "commits", from: "aaa", to: "bbb" } as const;
const keptRun = "/api/review?scope=commits&from=aaa&to=bbb&session=run";

test("a reload reads what was under review, in one read", async () => {
  early();
  const before = await open();
  expect(reads).toEqual(["/api/review"]);
  await before.state.load(run);
  await before.write("about those two");
  unmount();

  reads = [];
  early();
  const after = await open();
  expect(reads).toEqual([keptRun]);
  expect(after.state.review()?.scope).toEqual(run);
  expect(after.state.store.comments.map((comment) => comment.body)).toEqual(["about those two"]);
  // Once sent, nothing of it stays.
  after.finishButton().click();
  await settle();
  expect(after.state.isSent()).toBe(true);
  expect(sessionStorage).toHaveLength(0);
});

test("a reload that can't read what was under review shows what Yin was opened with, and says so", async () => {
  await (await open()).state.load(run);
  await settle();
  unmount();

  gone = ["aaa"];
  reads = [];
  early();
  const { state } = await open();
  expect(reads).toEqual([keptRun, "/api/review"]);
  expect(state.review()?.scope).toEqual({ kind: "all" });
  expect(state.failure()).toBe("");
  expect(document.body.textContent).toContain("what you had selected can't be read. Unknown commit.");
  unmount();

  // That is what is under review now, also for the next reload.
  reads = [];
  early();
  await open();
  expect(reads).toEqual(["/api/review?scope=all&session=run"]);
});

test("a reload with nothing answering keeps what was under review, for when it is tried again", async () => {
  await (await open()).state.load(run);
  await settle();
  unmount();

  // Only the first request fails, as on a network just waking: it is not taken for an answer.
  window.__YIN_REVIEW__ = Promise.reject(new TypeError("Failed to fetch"));
  reads = [];
  const { state } = await open();
  expect(state.failure()).toContain("Can't reach this Yin review.");
  expect(reads).toEqual([]);
  await state.retry();
  expect(state.review()?.scope).toEqual(run);
});

test("another run on the same address is read as it was opened", async () => {
  const { state, say } = await open();
  await state.load(run);
  await settle();
  // It restarted: the page reads the new run, and so does a reload.
  review.session = "next";
  await say("session", "next");
  expect(state.review()).toMatchObject({ session: "next", scope: { kind: "all" } });
  unmount();
  expect((await open()).state.review()).toMatchObject({ session: "next", scope: { kind: "all" } });
  unmount();
  // Or it restarted while the tab was gone, which then asks the new run for the old one's.
  sessionStorage.setItem("yin-scope", keptRun.replace("/api/review", ""));
  expect((await open()).state.review()).toMatchObject({ session: "next", scope: { kind: "all" } });
});

test("a comment on several commits names a range that holds the first of them, as Git does", async () => {
  review.scope = { kind: "commits", from: "aaaaaaaa1", to: "bbbbbbbb2" };
  const { state } = await open();
  state.saveComment({ file: "a.ts", side: "additions", start: 1, end: 1 }, "about both");
  await settle();
  expect(state.store.comments[0]!.scope).toBe("commits aaaaaaa^..bbbbbbb");
});

test("finishing waits for a setting already on its way, not only for one still waiting", async () => {
  const { preferences } = await open();
  const put = deferred();
  settingsHeld = put.promise;
  preferences.update({ wrap: !preferences.settings.wrap });
  void preferences.flushSaves(); // The save goes, and is held.
  let done = false;
  void preferences.flushSaves().then(() => (done = true));
  await settle();
  expect(done).toBe(false);
  put.release();
  await settle();
  expect(done).toBe(true);
});

test("the files one review leaves alone are never taken for the next one's", async () => {
  const { state } = await open();
  const read = deferred();
  reviewHeld = read.promise;
  review.scopeKey = "next";
  const loading = state.load();
  await settle();
  // Asked for while the next review is on its way: still the last one's.
  const list = deferred();
  unchangedHeld = list.promise;
  const asked = state.readCatalog();
  read.release();
  reviewHeld = undefined;
  await loading;
  list.release();
  unchangedHeld = undefined;
  await asked;
  await settle();
  expect(state.review()?.scopeKey).toBe("next");
  expect(state.catalog()).not.toEqual(["left alone by k"]);
  await state.readCatalog();
  expect(state.catalog()).toEqual(["left alone by next"]);
});

test("Finish finishes the review it was clicked on, not one that replaced it meanwhile", async () => {
  const { state, preferences } = await open();
  const put = deferred();
  settingsHeld = put.promise;
  preferences.update({ wrap: !preferences.settings.wrap });
  submitFails = true;
  const finishing = state.finish();
  await settle();
  // Yin restarts for another review while the setting is saved: the page does not read it.
  review.session = "another";
  await state.load();
  expect(state.review()?.session).toBe("run");
  put.release();
  // What went names the review Finish was clicked on (and this time it is refused).
  await expect(finishing).rejects.toThrow();
  expect(submitted.map((each) => each.session)).toEqual(["run"]);
  // Refused, the review is open again.
  expect(state.run().kind).toBe("open");
});

test("what is sent is what was written at the click, also while a setting is saved first", async () => {
  const page = await open();
  await page.write("before the click");
  const put = deferred();
  settingsHeld = put.promise;
  page.preferences.update({ wrap: !page.preferences.settings.wrap });
  page.finishButton().click();
  await settle();
  // Written, and an earlier one changed, while the setting is on its way.
  await page.write("after the click");
  const first = page.state.store.comments.find((comment) => comment.body === "before the click")!;
  page.state.saveComment({ ...page.globalTarget, id: first.id }, "rewritten");
  flush();
  put.release();
  await settle();
  expect(submitted).toHaveLength(1);
  expect(submitted[0]!.comments.map((comment) => comment.body)).toEqual(["before the click"]);
  expect($('[data-slot="toast"]').textContent).toContain("What you wrote while it was sending was not");
});

test("a reload that Finish called off goes on when the review could not be sent", async () => {
  const { state } = await open();
  const read = deferred();
  reviewHeld = read.promise;
  review.scopeKey = "reloaded";
  const reloading = state.load();
  await settle();
  submitFails = true;
  await expect(state.finish()).rejects.toThrow();
  read.release();
  reviewHeld = undefined;
  await reloading;
  await settle();
  expect(state.loading()).toBe(false);
  expect(state.review()?.scopeKey).toBe("reloaded");
});

test("Yin restarting while Finish is on its way leaves what was written to copy once it fails", async () => {
  const page = await open();
  await page.say("session", "run");
  await page.write("for this run");
  const sending = deferred();
  submitHeld = sending.promise;
  submitFails = true;
  const finishing = page.state.finish();
  await settle();
  // The stream comes back to a new run while the review is on its way.
  review.session = "another";
  await page.say("session", "another");
  expect(page.state.run().kind).toBe("sending");
  sending.release();
  await expect(finishing).rejects.toThrow();
  await settle();
  // Refused by the run that is gone: never sent to the new one, which never read its review.
  expect(page.state.isOrphaned()).toBe(true);
  expect(page.state.review()?.session).toBe("run");
  expect(page.state.store.comments.map((comment) => comment.body)).toEqual(["for this run"]);
  // Let go of, the page reads what Yin has now, by itself.
  page.state.deleteComments(page.state.store.comments.map((comment) => comment.id));
  await settle();
  expect(page.state.isOrphaned()).toBe(false);
  expect(page.state.review()?.session).toBe("another");
});

test("the warning that comments can only be copied goes once the page reads the new run", async () => {
  const page = await open();
  await page.write("for the old run");
  review.session = "other";
  await page.state.load();
  await settle();
  expect(page.state.isOrphaned()).toBe(true);
  expect($('[data-slot="toast"]').textContent).toContain("can only be copied");
  // The reader lets the comment go; the page reads what Yin has now.
  page.state.deleteComments(page.state.store.comments.map((comment) => comment.id));
  await settle();
  expect(page.state.isOrphaned()).toBe(false);
  await new Promise((done) => setTimeout(done, 500));
  expect(document.body.textContent).not.toContain("can only be copied");
});

test("a comment let go on a page Yin left is not put back into the run read since", async () => {
  const page = await open();
  await page.write("for the old run");
  review.session = "other";
  page.state.heard("other");
  await settle();
  expect(page.state.isOrphaned()).toBe(true);
  const restore = page.state.deleteComment(page.state.store.comments[0]!.id)!;
  await settle();
  // Nothing left to copy: the page reads the run Yin has now.
  expect(page.state.review()?.session).toBe("other");
  expect(restore()).toBe(false);
  expect(page.state.store.comments).toEqual([]);
  // Deleted and put back on the run it was written for, it is.
  await page.write("for this run");
  const again = page.state.deleteComment(page.state.store.comments[0]!.id)!;
  expect(again()).toBe(true);
  expect(page.state.store.comments.map((comment) => comment.body)).toEqual(["for this run"]);
});

test("another run is read as it was started, not as this page last chose to see", async () => {
  const page = await open();
  await page.state.load({ kind: "pr", number: 1 });
  await settle();
  expect(reads.at(-1)).toContain("pr");
  review.session = "other";
  page.state.heard("other");
  await settle();
  expect(page.state.review()?.session).toBe("other");
  expect(reads.at(-1)).toBe("/api/review");
});

test("a comment being written as the review is replaced names what it was written on", async () => {
  review.scope = { kind: "pr", number: 1 };
  review.patch = patchOf("a.ts");
  const { state } = await open();
  state.compose({ file: "a.ts", side: "additions", start: 1, end: 1 });
  state.setComposerText("about the first pull request");
  // Another pull request, without those lines: the comment is kept as written, on the first.
  review.scope = { kind: "pr", number: 2 };
  review.patch = patchOf("b.ts");
  await state.load({ kind: "pr", number: 2 });
  await settle();
  const kept = state.store.comments.find((comment) => comment.body === "about the first pull request");
  expect(kept?.scope).toBe("PR #1");
  expect(kept?.excerpt).toEqual(["y"]);
});

test("what is written while the review is on its way is not lost with the tab", async () => {
  const close = vi.spyOn(window, "close").mockImplementation(() => {});
  const page = await open();
  const sending = deferred();
  submitHeld = sending.promise;
  page.finishButton().click();
  await settle();
  await page.write("one more thing");
  sending.release();
  await settle();
  expect(submitted).toHaveLength(1);
  expect(submitted[0]!.comments.map((comment) => comment.body)).not.toContain("one more thing");
  expect(close).not.toHaveBeenCalled();
  expect($('[data-slot="toast"]').textContent).toContain("What you wrote while it was sending was not");
  // It passed with nothing in it, and what came later asks before the tab goes.
  const overlay = () => $(".overlay").textContent;
  expect(overlay()).toContain("The review passed.");
  expect(overlay()).toContain("copy it before closing");
  const leaving = () => {
    const event = new Event("beforeunload", { cancelable: true });
    dispatchEvent(event);
    return event.defaultPrevented;
  };
  expect(leaving()).toBe(true);
  // Copied, the reader has it.
  const clipboard: string[] = [];
  const held = deferred();
  Object.defineProperty(navigator, "clipboard", {
    value: {
      writeText: async (text: string) => {
        clipboard.push(text);
        await held.promise;
      },
    },
    configurable: true,
  });
  const copy = [...document.querySelectorAll("button")].find((e) => e.textContent === "Copy the rest")!;
  copy.click();
  await settle();
  // Edited while it is copied: what is on the clipboard is not what it says now.
  const late = page.state.store.comments.find((comment) => comment.body === "one more thing")!;
  page.state.saveComment({ ...page.globalTarget, id: late.id }, "and then some");
  flush();
  held.release();
  await settle();
  expect(clipboard.join("")).toContain("one more thing");
  expect(leaving()).toBe(true);
  expect(overlay()).toContain("copy it before closing");
});

test("the tab counts what closing it would lose, and offers a refresh only while it can", async () => {
  vi.spyOn(window, "close").mockImplementation(() => {});
  review.version = 0;
  const page = await open({ held: true });
  expect(document.title).toBe("Yin");
  // Written before any review is read, it is still counted.
  await page.write("early");
  expect(document.title).toBe("(1) Yin");
  await page.read();
  expect(document.title).toBe("(1) demo › feature vs main — Yin");
  const { state, globalTarget } = page;
  // A comment being written counts; one being changed is counted already.
  state.compose(globalTarget);
  state.setComposerText("half written");
  flush();
  expect(document.title).toBe("(2) demo › feature vs main — Yin");
  state.cancelComposer();
  state.compose({ ...globalTarget, id: state.store.comments[0]!.id });
  state.setComposerText("early, changed");
  flush();
  expect(document.title).toBe("(1) demo › feature vs main — Yin");
  state.cancelComposer();
  state.heard("run");
  state.changed(1);
  flush();
  expect(document.title).toBe("(1) ↻ demo › feature vs main — Yin");
  // Sent, nothing is left to lose, and a sent review is not read again.
  page.finishButton().click();
  await settle();
  expect(state.isSent()).toBe(true);
  expect(document.title).toBe("demo › feature vs main — Yin");
});
