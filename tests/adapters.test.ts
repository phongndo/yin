// Exercise the installed adapters' command handlers with a stand-in review process.
import { afterEach, beforeEach, expect, test } from "bun:test";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

let dir: string;
beforeEach(async () => {
  dir = await mkdtemp(join(tmpdir(), "yin-adapter-"));
  await mkdir(join(dir, "workspace"));
  await writeFile(
    join(dir, "yin"),
    // Says what `yin review --events` does: the link, then how the review ended (from $0.events, if
    // a test wrote it).
    `#!/bin/sh
printf "%s\\n" "$@" > "$0.args"
if [ -f "$0.events" ]; then cat "$0.events"; exit; fi
echo '{"event":"open","url":"http://example.invalid/"}'
echo '{"event":"passed"}'
`,
    { mode: 0o755 },
  );
});
afterEach(() => rm(dir, { recursive: true, force: true }));

async function install(name: string) {
  const adapter = await readFile(join(import.meta.dir, "../cli/harness", name + ".ts"), "utf8");
  const file = join(dir, name + ".ts");
  await writeFile(
    file,
    adapter.replace('"yin"; // install', JSON.stringify(join(dir, "yin")) + "; // install"),
  );
  return (await import(file)).default;
}

test("Amp opens without a status API and finds a completed edit across a page boundary", async () => {
  const setup = await install("amp");
  const messages = [
    { content: [{ type: "tool_use", id: "edit", name: "edit_file", input: { path: "../repo/b" } }] },
    { content: [{ type: "tool_result", toolUseID: "edit", status: "done" }] },
    ...Array.from({ length: 19 }, () => ({ content: [{ type: "text" }] })),
  ];
  const pages: number[] = [];
  const thread = {
    id: "example",
    messages({ offset, limit }: { offset: number; limit: number }) {
      pages.push(offset);
      const end = messages.length - offset;
      return messages.slice(Math.max(0, end - limit), end);
    },
  };
  const finished = Promise.withResolvers<void>();
  const ctx = {
    thread,
    system: { workspaceRoot: join(dir, "workspace") },
    ui: {
      notify: async (text: string) => {
        if (text === "The review passed.") finished.resolve();
      },
    },
  };
  let command!: (ctx: unknown) => Promise<void>;
  setup({
    helpers: {
      filesModifiedByToolCall: (call: { input: { path: string } }) => [call.input.path],
      filePathFromURI: (path: string) => path,
    },
    registerCommand: (_id: string, _spec: unknown, handler: typeof command) => {
      command = handler;
    },
    on() {},
    onDispose() {},
  });
  await command(ctx);
  await finished.promise;
  expect(pages).toEqual([0, 20]);
  expect(await readFile(join(dir, "yin.args"), "utf8")).toEndWith("--near\n" + join(dir, "repo/b") + "\n");
});

test("Amp: a review that could not start is not left opening", async () => {
  const setup = await install("amp");
  const notes: string[] = [];
  const passed = Promise.withResolvers<void>();
  const ctx = {
    thread: { id: "example", messages: () => [], cancel: async () => {} },
    system: { workspaceRoot: join(dir, "workspace") },
    ui: {
      notify: async (text: string) => {
        notes.push(text);
        if (text === "The review passed.") passed.resolve();
      },
    },
  };
  let started!: (event: { message: string }, ctx: unknown) => Promise<unknown>;
  setup({
    helpers: { filesModifiedByToolCall: () => [], filePathFromURI: (path: string) => path },
    registerCommand() {},
    on: (name: string, handler: typeof started) => {
      if (name === "agent.start") started = handler;
    },
    onDispose() {},
  });
  // No process takes a NUL in its arguments: spawning throws at once.
  await started({ message: "/yin a\0b" }, ctx);
  expect(notes.at(-1)).toContain("Could not run");
  await started({ message: "/yin" }, ctx);
  await passed.promise;
  expect(notes).not.toContain("Yin is already opening.");
});

test("Oh My Pi selects successful files from apply-patch, hashline and AST edit results", async () => {
  const setup = await install("pi");
  let command!: (typed: string, ctx: unknown) => Promise<void>;
  setup({
    registerCommand: (_id: string, spec: { handler: typeof command }) => {
      command = spec.handler;
    },
    on() {},
  });
  const cases = [
    {
      toolName: "edit",
      args: { input: "*** Begin Patch" },
      details: {
        perFileResults: [
          { path: "../b/first" },
          { path: "../b/last" },
          { path: "../other/failed", isError: true },
        ],
      },
    },
    { toolName: "edit", args: { input: "[../b/last]" }, details: { path: "../b/last" } },
    { toolName: "ast_edit", args: { paths: ["../b"] }, details: { applied: true, files: ["../b/last"] } },
  ];
  for (const { toolName, args, details } of cases) {
    const messages = [
      { role: "assistant", content: [{ type: "toolCall", name: toolName, id: "edit", arguments: args }] },
      { role: "toolResult", toolName, toolCallId: "edit", isError: false, details },
      {
        role: "toolResult",
        toolName: "ast_edit",
        isError: false,
        details: { applied: false, files: ["preview"] },
      },
    ];
    const finished = Promise.withResolvers<void>();
    await command("", {
      cwd: join(dir, "workspace"),
      hasUI: true,
      sessionManager: { getBranch: () => messages.map((message) => ({ type: "message", message })) },
      ui: {
        setStatus() {},
        notify: (text: string) => text === "The review passed." && finished.resolve(),
      },
    });
    await finished.promise;
    expect(await readFile(join(dir, "yin.args"), "utf8")).toEndWith("--near\n" + join(dir, "b/last") + "\n");
  }
});

test.skipIf(!Bun.which("python3"))(
  "Hermes keeps links, edits and pending feedback within their session",
  () => {
    const done = Bun.spawnSync(["python3", "-B", join(import.meta.dir, "hermes_adapter.py")]);
    if (done.exitCode) throw new Error(done.stderr.toString() + done.stdout.toString());
  },
);

test("Pi sends feedback larger than a pipe's buffer whole, and confirms it", async () => {
  const setup = await install("pi");
  const text = "x".repeat(200_000);
  const events = [
    { event: "open", url: "http://example.invalid/" },
    { event: "feedback", text, receipt: "r".repeat(24), file: "kept.md" },
  ];
  await writeFile(join(dir, "yin.events"), events.map((event) => JSON.stringify(event) + "\n").join(""));
  let command!: (typed: string, ctx: unknown) => Promise<void>;
  const sent = Promise.withResolvers<string>();
  setup({
    registerCommand: (_id: string, spec: { handler: typeof command }) => {
      command = spec.handler;
    },
    on() {},
    sendUserMessage: async (message: string) => sent.resolve(message),
  });
  await command("", {
    cwd: join(dir, "workspace"),
    hasUI: true,
    sessionManager: { getBranch: () => [] },
    ui: { setStatus() {}, notify() {} },
  });
  expect((await sent.promise).length).toBe(text.length);
  // The receipt goes back to yin, which lets go of the kept copy.
  for (let i = 0; i < 100 && !(await readFile(join(dir, "yin.args"), "utf8")).startsWith("hook"); i++)
    await Bun.sleep(20);
  expect(await readFile(join(dir, "yin.args"), "utf8")).toBe(`hook\ndelivered\n${"r".repeat(24)}\n`);
});

test("Pi: a review that could not start says why", async () => {
  const setup = await install("pi");
  let command!: (typed: string, ctx: unknown) => Promise<void>;
  setup({
    registerCommand: (_id: string, spec: { handler: typeof command }) => {
      command = spec.handler;
    },
    on() {},
    sendUserMessage: async () => {},
  });
  const notes: string[] = [];
  // No process takes a NUL in its arguments: spawning throws at once.
  await command("a\0b", {
    cwd: join(dir, "workspace"),
    hasUI: true,
    sessionManager: { getBranch: () => [] },
    ui: { setStatus() {}, notify: (text: string) => notes.push(text) },
  });
  expect(notes.at(-1)).toContain("Could not run");
});
