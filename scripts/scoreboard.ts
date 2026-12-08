// Run from the project shell. Stdout is one JSON report, including when a check fails.
// Compare on the same machine: bun run scoreboard --compare /tmp/yin-before.json
import { parseSync, traverse, types as t } from "@babel/core";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { cpus, hostname, tmpdir } from "node:os";
import { resolve } from "node:path";
import { parseArgs } from "node:util";

import { bunResults, cliChecks, type Result } from "./scoreboard-results.ts";

const root = resolve(import.meta.dir, "..");
const { values } = parseArgs({ options: { compare: { type: "string" } }, strict: true });
const version = 2;
const machine = [hostname(), process.platform, process.arch, cpus()[0]?.model, Bun.version].join("/");
const reference = values.compare ? JSON.parse(readFileSync(values.compare, "utf8")) : undefined;
const metrics = ["cli_ms", "render_ms", "script_kb", "cli_rss_mb", "heap_mb", "pending_pages_ms"] as const;
type Metric = (typeof metrics)[number];
const positive = (n: unknown): n is number => typeof n === "number" && Number.isFinite(n) && n > 0;
if (
  values.compare &&
  !(
    [1, version].includes(reference?.version) &&
    reference.machine === machine &&
    metrics.every((key) => positive(reference.performance?.[key]))
  )
)
  throw new Error("Comparison needs a complete performance report from this scoreboard version and machine.");

const suites: Record<string, { passed: boolean; skipped?: number; executable?: string }> = {};
const errors: string[] = [];
const chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
async function run(name: string, cmd: string[], env: Record<string, string> = {}) {
  console.error(`[scoreboard] ${name}`);
  const child = Bun.spawn(cmd, {
    cwd: root,
    stdin: "ignore",
    stdout: "pipe",
    stderr: "pipe",
    env: { ...process.env, NO_COLOR: "1", ...env },
  });
  const [stdout, stderr, code] = await Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ]);
  suites[name] = { passed: code === 0 };
  if (code !== 0) {
    errors.push(name);
    console.error([stdout.slice(-4500), stderr.slice(-4500)].join("\n"));
  }
  return { stdout, stderr, ok: code === 0 };
}

const invariants: Record<string, Result> = {};
const transitions: Record<string, Result> = {};
const optional = new Set([
  "tailnet_authorization",
  "repository_lfs",
  "repository_bind_mount",
  "repository_jj_colocated",
  "repository_jj_separate",
  "repository_jj_merge",
]);
const flags: { path: string; line: number; declaration: string }[] = [];
const performance: Partial<Record<Metric, number>> = {};
const cargo = ["--manifest-path", "cli/Cargo.toml", "--locked"];

async function buildYin(release: boolean) {
  const name = release ? "release build" : "debug build";
  const build = await run(name, [
    "cargo",
    "build",
    ...cargo,
    "--bin",
    "yin",
    ...(release ? ["--release"] : []),
    "--message-format=json-render-diagnostics",
  ]);
  if (!build.ok) return;
  for (const line of build.stdout.trim().split("\n")) {
    const message = JSON.parse(line);
    if (
      message.reason === "compiler-artifact" &&
      message.target.name === "yin" &&
      message.target.kind.includes("bin") &&
      typeof message.executable === "string"
    ) {
      suites[name]!.executable = message.executable;
      return message.executable as string;
    }
  }
  throw new Error(`Cargo reported no yin executable for the ${name}`);
}

async function checkRepository() {
  if ((await run("page build", ["bun", "run", "build:web"])).ok) await buildYin(true);
  await run("checks", ["bun", "run", "check"]);
  await run("release metadata", ["bun", "scripts/release.ts", "check"]);
  const rust = await run("Rust tests", ["cargo", "test", ...cargo]);
  const rustResult = (name: string): Result => {
    const line = rust.stdout
      .split("\n")
      .find((line) => line.startsWith(`test presence::tests::${name} ... `));
    if (!line) return "missing";
    if (line.endsWith(" ... ok")) return "passed";
    return line.includes(" ... ignored") ? "skipped" : "failed";
  };
  invariants.status_reads = rustResult("reading_status_preserves_the_next_arrival_and_its_deadline");
  invariants.late_leave = rustResult("a_late_leave_cannot_consume_the_replacement_pages_load");
  transitions.presence_timers = rustResult(
    "timer_cause_determines_whether_a_loading_page_can_hold_the_review",
  );
  suites["Rust tests"]!.skipped = Number(rust.stdout.match(/(\d+) ignored;/)?.[1] ?? 0);

  const debug = await buildYin(false);
  const temp = mkdtempSync(resolve(tmpdir(), "yin-scoreboard-"));
  type Case = { title: string; status: string; failureMessages: string[] };
  let cases: Case[] = [];
  try {
    const junit = resolve(temp, "cli.xml");
    const name = "contract, install and adapter tests";
    if (debug)
      await run(name, ["bun", "test", "./tests/", "--reporter=junit", "--reporter-outfile", junit], {
        YIN: debug,
      });
    const cli = existsSync(junit) ? bunResults(readFileSync(junit, "utf8")) : undefined;
    if (cli) suites[name]!.skipped = cli.skipped;
    const checks = cliChecks(cli);
    Object.assign(invariants, checks.invariants);
    Object.assign(transitions, checks.transitions);
    const output = resolve(temp, "web.json");
    await run("page tests", ["bun", "run", "test:web", "--reporter=json", "--outputFile", output]);
    if (existsSync(output)) {
      const web = JSON.parse(readFileSync(output, "utf8"));
      cases = web.testResults.flatMap((suite: { assertionResults: Case[] }) => suite.assertionResults);
      for (const test of cases.filter((item) => item.status === "failed"))
        console.error(test.title, test.failureMessages.join("\n"));
    }
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
  const webResult = (title: string): Result => {
    const test = cases.find((test) => test.title === title);
    if (!test) return "missing";
    if (test.status === "passed") return "passed";
    return ["skipped", "pending", "todo"].includes(test.status) ? "skipped" : "failed";
  };
  suites["page tests"]!.skipped = cases.filter((test) =>
    ["pending", "skipped", "todo"].includes(test.status),
  ).length;
  invariants.page_event_order = webResult("whatever happens, in any order, what must hold holds");
  transitions.page_review = webResult(
    "every event, from every place the page can be, goes where the table says",
  );
  transitions.page_save = webResult("whatever happens, one save at a time, and the last change always lands");
}

async function inventoryFlags() {
  // Four boolean fields in one record are a lead to inspect. Independent settings can be perfectly valid.
  const lint = await run("Rust flag inventory", [
    "cargo",
    "clippy",
    ...cargo,
    "--message-format=json",
    "--",
    "-W",
    "clippy::struct_excessive_bools",
  ]);
  for (const line of lint.stdout.trim().split("\n").filter(Boolean)) {
    const { message } = JSON.parse(line);
    if (message?.code?.code !== "clippy::struct_excessive_bools") continue;
    const span = message.spans.find((s: { is_primary: boolean }) => s.is_primary);
    flags.push({
      path: `cli/${span.file_name}`,
      line: span.line_start,
      declaration: span.text[0].text.trim(),
    });
  }
  const files = await run("source inventory", [
    "git",
    "ls-files",
    "-z",
    "--cached",
    "--others",
    "--exclude-standard",
  ]);
  for (const path of files.stdout.split("\0")) {
    if (!/\.(ts|tsx)$/.test(path) || /(?:^|\/)(?:tests|\.agents|\.claude)\/|\.(?:d|gen)\.ts$/.test(path))
      continue;
    const source = resolve(root, path);
    if (!existsSync(source)) continue;
    const ast = parseSync(readFileSync(source, "utf8"), {
      filename: path,
      configFile: false,
      babelrc: false,
      parserOpts: { plugins: path.endsWith(".tsx") ? ["typescript", "jsx"] : ["typescript"] },
    });
    if (!ast) throw new Error(`Could not parse ${path}`);
    traverse(ast, {
      "TSInterfaceBody|TSTypeLiteral"(node) {
        const record = node.node;
        const members = t.isTSInterfaceBody(record)
          ? record.body
          : t.isTSTypeLiteral(record)
            ? record.members
            : [];
        const fields = members.filter(
          (p) => t.isTSPropertySignature(p) && t.isTSBooleanKeyword(p.typeAnnotation?.typeAnnotation),
        );
        if (fields.length < 4) return;
        const type = node.findParent(
          (p) => p.isTSInterfaceDeclaration() || p.isTSTypeAliasDeclaration(),
        )?.node;
        flags.push({
          path,
          line: record.loc!.start.line,
          declaration:
            type && (t.isTSInterfaceDeclaration(type) || t.isTSTypeAliasDeclaration(type))
              ? type.id.name
              : "object type",
        });
      },
    });
  }
  flags.sort((a, b) => a.path.localeCompare(b.path) || a.line - b.line);
}

async function benchmark() {
  const yin = suites["release build"]?.executable;
  if (yin) {
    const bench = await run(
      "review benchmark",
      ["bun", "scripts/bench.ts", "--metrics-only", "--yin", yin],
      !process.env.CHROMIUM && existsSync(chrome) ? { CHROMIUM: chrome } : {},
    );
    if (bench.ok) Object.assign(performance, JSON.parse(bench.stdout));
    const pending = await run("pending pages benchmark", [
      "cargo",
      "test",
      ...cargo,
      "--release",
      "presence::tests::pending_pages_benchmark",
      "--",
      "--ignored",
      "--exact",
      "--nocapture",
    ]);
    const ns = pending.stderr.match(/^pending_pages_ns=(\d+)$/m);
    if (pending.ok && ns) performance.pending_pages_ms = Number(ns[1]) / 1e6;
  }
}

for (const step of [checkRepository, inventoryFlags, benchmark]) {
  try {
    await step();
  } catch (error) {
    errors.push(String(error));
    console.error(error);
  }
}
for (const key of metrics) if (!positive(performance[key])) errors.push(`missing performance.${key}`);
for (const [name, result] of Object.entries({ ...invariants, ...transitions }))
  if (result !== "passed" && !(result === "skipped" && optional.has(name))) errors.push(`${name}: ${result}`);
const ratios = reference
  ? Object.fromEntries(
      metrics
        .filter((k) => positive(performance[k]))
        .map((k) => [k, performance[k]! / reference.performance[k]]),
    )
  : undefined;
if (ratios && !(ratios.pending_pages_ms! <= 0.8)) errors.push("pending pages improvement below 20%");
console.log(
  JSON.stringify(
    {
      version,
      machine,
      passed: !errors.length,
      suites,
      invariants,
      transitions,
      flagCandidates: flags,
      performance,
      ratios,
      errors,
    },
    null,
    2,
  ),
);
process.exitCode = errors.length ? 1 : 0;
