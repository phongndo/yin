import { expect, test } from "vitest";
import { comparePaths, mergePaths, sortPaths } from "../files.ts";

const paths = [
  "src/b.ts",
  "README.md",
  "src/a/z.ts",
  "a.ts",
  "src/A10.ts",
  "src/a2.ts",
  "lib/util.ts",
  "Z.md",
];

test("paths sort as the tree lists them, each split once", () => {
  expect(sortPaths(paths)).toEqual(paths.toSorted(comparePaths));
  // Folders before files at each level, numbers as numbers.
  expect(sortPaths(paths)).toEqual([
    "lib/util.ts",
    "src/a/z.ts",
    "src/a2.ts",
    "src/A10.ts",
    "src/b.ts",
    "a.ts",
    "README.md",
    "Z.md",
  ]);
});

test("two lists in the tree's order merge into one in that order", () => {
  const sorted = sortPaths(paths);
  const changed = sorted.filter((_, at) => at % 3 === 0);
  const rest = sorted.filter((_, at) => at % 3 !== 0);
  expect(mergePaths(changed, rest)).toEqual(sorted);
  expect(mergePaths([], rest)).toEqual(rest);
  expect(mergePaths(changed, [])).toEqual(changed);
});
