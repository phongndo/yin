import { expect, test } from "bun:test";
import { bunResults, cliChecks } from "../scripts/scoreboard-results.ts";

test("the scoreboard keeps each contract's outcome and matches its whole name", () => {
  const file = "tests/contract.test.ts";
  const report = bunResults(`<testsuites><testsuite><testsuite>
    <testcase file="${file}" classname="yin review" name="a review writes nothing to the repository"><failure/></testcase>
    <testcase file="${file}" classname="yin review" name="with the temporary folder in the repository under review, nothing is written there"/>
    <testcase file="${file}" classname="yin review" name="Git LFS keeps nothing in the repository while it is reviewed"><skipped/></testcase>
    <testcase file="${file}" classname="yin review" name="serves the review, guards every route, and returns feedback on stdout"/>
    <testcase file="${file}" classname="yin review" name="on a tailnet, the link lets in its owner&apos;s devices alone"><error/></testcase>
    <testcase file="tests/install.test.ts" classname="" name="--dry-run writes nothing else"/>
    <testcase file="tests/install.test.ts" classname="different suite" name="--dry-run writes nothing"/>
    <testcase file="tests/another.test.ts" classname="" name="--dry-run writes nothing"/>
  </testsuite></testsuite></testsuites>`);
  const { invariants } = cliChecks(report);
  expect(report.skipped).toBe(1);
  expect(invariants.repository_split_index).toBe("failed");
  expect(invariants.repository_temp_dir).toBe("passed");
  expect(invariants.repository_lfs).toBe("skipped");
  expect(invariants.loopback_routes_and_feedback).toBe("passed");
  expect(invariants.tailnet_authorization).toBe("failed");
  expect(invariants.dry_run).toBe("missing");
});
