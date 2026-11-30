import { flush } from "solid-js";
import { expect, test } from "vitest";
import { readableError } from "../words.ts";

test("a tool's failure reads as what to do, or as sentences", () => {
  expect(
    readableError(
      "To get started with GitHub CLI, please run:  gh auth login\nAlternatively, populate the GH_TOKEN environment variable",
    ),
  ).toBe("Sign in to GitHub first: run gh auth login, then look again.");
  expect(readableError("glab auth login is needed")).toBe(
    "Sign in to GitLab first: run glab auth login, then look again.",
  );
  expect(readableError("no remote found\nis this a fork?\n")).toBe("No remote found. Is this a fork?");
});

test("a touch screen without a keyboard is offered no chords, but still the prefixes it can type", async () => {
  const { keyHint, setTouchOnly, touchOnly } = await import("../ui.ts");
  const was = touchOnly();
  setTouchOnly(true);
  flush();
  expect(keyHint("⇧⌘F")).toBeUndefined();
  expect(keyHint("Ctrl+Shift+F")).toBeUndefined();
  expect(keyHint("/")).toBe("/");
  setTouchOnly(false);
  flush();
  expect(keyHint("⇧⌘F")).toBe("⇧⌘F");
  setTouchOnly(was);
});
