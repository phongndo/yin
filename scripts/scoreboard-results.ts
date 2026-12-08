// Bun's JUnit report keeps the file, suite and complete title even when terminal output is colored.
export type Result = "passed" | "failed" | "skipped" | "missing";

export function bunResults(xml: string) {
  const cases = new Map<string, Result>();
  function read(node: Bun.XML.Node) {
    const children = node.children.filter((c): c is Bun.XML.Node => typeof c === "object" && "name" in c);
    if (node.name !== "testcase") {
      for (const child of children) read(child);
      return;
    }
    const { file, classname, name } = node.attributes;
    const key = JSON.stringify([file, classname, name]);
    if (cases.has(key)) throw new Error(`Duplicate test case ${key}`);
    const tags = children.map((child) => child.name);
    const result =
      tags.includes("failure") || tags.includes("error")
        ? "failed"
        : tags.includes("skipped")
          ? "skipped"
          : "passed";
    cases.set(key, result);
  }
  read(Bun.XML.parse(xml, { compact: false }));
  return {
    skipped: [...cases.values()].filter((result) => result === "skipped").length,
    get: (file: string, suite: string, title: string): Result =>
      cases.get(JSON.stringify([file, suite, title])) ?? "missing",
  };
}

/** The contract guarantees each test actually exercised, including platform-dependent skips. */
export function cliChecks(cli?: ReturnType<typeof bunResults>) {
  const invariants: Record<string, Result> = {};
  const transitions: Record<string, Result> = {};
  const contract = (title: string) => cli?.get("tests/contract.test.ts", "yin review", title) ?? "missing";
  invariants.repository_split_index = contract("a review writes nothing to the repository");
  invariants.repository_temp_dir = contract(
    "with the temporary folder in the repository under review, nothing is written there",
  );
  invariants.repository_git_config = contract(
    "the user's Git configuration neither changes the paths read nor writes to the repository",
  );
  invariants.repository_lfs = contract("Git LFS keeps nothing in the repository while it is reviewed");
  invariants.repository_state_dir = contract(
    "with Yin's state folder in the repository under review, nothing is written there, and no feedback is lost",
  );
  invariants.repository_git_dir = contract(
    "a work tree Git finds through GIT_DIR, holding Yin's state folder, gets nothing written either",
  );
  invariants.repository_codex_hook = contract(
    "Codex's hook keeps out of the repository its review will review, wherever that is found",
  );
  invariants.repository_bind_mount = contract(
    "a state folder mounted from inside the repository under review is kept out of",
  );
  invariants.repository_jj_colocated = contract(
    "a Jujutsu workspace colocated is read through its Git repository, and nothing is written, not even a time",
  );
  invariants.repository_jj_separate = contract(
    "a Jujutsu workspace not colocated is read through its Git repository, and nothing is written, not even a time",
  );
  invariants.repository_jj_merge = contract(
    "a Jujutsu merge, a base at the root, and two operations at once are each said plainly, and nothing is written",
  );
  invariants.loopback_routes_and_feedback = contract(
    "serves the review, guards every route, and returns feedback on stdout",
  );
  invariants.tailnet_authorization = contract("on a tailnet, the link lets in its owner's devices alone");
  invariants.dry_run = cli?.get("tests/install.test.ts", "", "--dry-run writes nothing") ?? "missing";
  transitions.upgrade =
    cli?.get(
      "tests/install.test.ts",
      "",
      "the next review after an upgrade refreshes untouched files only",
    ) ?? "missing";
  transitions.adapter_open =
    cli?.get("tests/adapters.test.ts", "", "Amp: a review that could not start is not left opening") ??
    "missing";
  return { invariants, transitions };
}
