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
