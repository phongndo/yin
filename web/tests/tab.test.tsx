import { expect, test } from "vitest";
import type { Scope } from "../../src/protocol.ts";
import type { Review } from "../lifecycle.ts";
import { hueOf, tabIcon, tabTitle } from "../tab.ts";

const review = (scope: Scope, label = "tab-title", repository = "yin"): Review =>
  ({ repository, branch: "tab-title", scope, label, session: "s", version: 0 }) as Review;
const calm = { unsent: 0, stale: false, orphaned: false };

test("a tab names its repository first, then what of it is under review, and Yin last", () => {
  const title = (scope: Scope, label?: string) => tabTitle({ ...calm, review: review(scope, label) });
  // Two tabs of a branch may compare it with different bases.
  expect(title({ kind: "all" }, "tab-title vs origin/main")).toBe("yin › tab-title vs origin/main — Yin");
  expect(title({ kind: "all", base: "release" }, "tab-title vs release")).toBe(
    "yin › tab-title vs release — Yin",
  );
  expect(title({ kind: "all" }, "main")).toBe("yin › main — Yin");
  expect(title({ kind: "uncommitted" })).toBe("yin › tab-title ± — Yin");
  expect(title({ kind: "staged" })).toBe("yin › tab-title (staged) — Yin");
  expect(title({ kind: "pr", number: 142 }, "PR #142 Fix the cookie")).toBe(
    "yin › #142 Fix the cookie — Yin",
  );
  expect(title({ kind: "pr", number: 7 }, "MR !7 Bump")).toBe("yin › !7 Bump — Yin");
  expect(title({ kind: "commits", from: "a", to: "b" }, "Commits ce7c6f0–3935317")).toBe(
    "yin › ce7c6f0–3935317 — Yin",
  );
  expect(title({ kind: "commits", from: "a", to: "a" }, "Commit ce7c6f0")).toBe("yin › ce7c6f0 — Yin");
});

test("what needs the reader comes before the name", () => {
  const all = review({ kind: "all" });
  expect(tabTitle({ ...calm, review: all, unsent: 3 })).toBe("(3) yin › tab-title — Yin");
  expect(tabTitle({ ...calm, review: all, stale: true })).toBe("↻ yin › tab-title — Yin");
  expect(tabTitle({ ...calm, review: all, unsent: 1, stale: true })).toBe("(1) ↻ yin › tab-title — Yin");
  // Taken over by another run, the repository's changes are that run's to show.
  expect(tabTitle({ ...calm, review: all, unsent: 2, stale: true, orphaned: true })).toBe(
    "(2) ⚠ yin › tab-title — Yin",
  );
});

test("with no review read yet, the tab is Yin, and still counts what was written", () => {
  expect(tabTitle({ ...calm, review: undefined })).toBe("Yin");
  expect(tabTitle({ ...calm, review: undefined, unsent: 1 })).toBe("(1) Yin");
  expect(decodeURIComponent(tabIcon(undefined, true))).toContain(`fill="#ffffff"`);
});

test("a repository keeps its colour, out of the red of the unsent dot", () => {
  expect(hueOf("yin")).toBe(hueOf("yin"));
  expect(hueOf("yin")).not.toBe(hueOf("nix-config"));
  for (const name of ["", "a", "yin", "nix-config", "ünïcode", "x".repeat(200)]) {
    expect(hueOf(name)).toBeGreaterThanOrEqual(30);
    expect(hueOf(name)).toBeLessThan(330);
  }
  const plain = decodeURIComponent(tabIcon("yin", false));
  const dotted = decodeURIComponent(tabIcon("yin", true));
  expect(plain).toContain(`hsl(${hueOf("yin")} `);
  expect(plain).not.toContain("<circle");
  expect(dotted).toContain("<circle");
});
