import { parsePatchFiles } from "@pierre/diffs";
import { expect, test } from "vitest";
import { comparePaths, completeWhole, mergePaths, sortPaths } from "../files.ts";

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

// patches/@pierre…diffs: a file's lines are cut from its text when first read.
test("a file's lines are its own however they are read first", () => {
  const patch = [
    "diff --git a/a.ts b/a.ts",
    "index 1..2 100644",
    "--- a/a.ts",
    "+++ b/a.ts",
    "@@ -1,2 +1,3 @@ fn é—😀()",
    " kept",
    "-old",
    "+new",
    "+end",
    "\\ No newline at end of file",
    "",
  ].join("\n");
  const file = () => parsePatchFiles(patch)[0]!.files[0]!;
  const additionLines = ["kept\n", "new\n", "end"];
  const deletionLines = ["kept\n", "old\n"];
  expect(file().additionLines).toEqual(additionLines);
  expect(file().deletionLines).toEqual(deletionLines);
  // The same list each time: the renderer tells by that whether a file changed.
  const read = file();
  expect(read.additionLines).toBe(read.additionLines);
  // Copied, and sent to a worker.
  expect({ ...file() }).toMatchObject({ additionLines, deletionLines });
  expect(structuredClone(file())).toMatchObject({ additionLines, deletionLines });
  // Written to, as a partial diff made whole is.
  const written = file();
  written.additionLines = ["other\n"];
  expect(written.additionLines).toEqual(["other\n"]);
  expect(written.deletionLines).toEqual(deletionLines);
  expect(completeWhole(file())).toMatchObject({ isPartial: false, additionLines, deletionLines });
});
