// Amp's `/patch`, written by `patchr install`: runs `patchr review` beside the
// thread instead of inside a model turn, then appends the feedback as the
// user's message. Plugins run in a shared Bun process across threads.
import { type ChildProcess, spawn } from "node:child_process";
import { resolve } from "node:path";
import type { PluginAPI, PluginSystem, PluginThread, PluginUI, StatusItem } from "@ampcode/plugin";

export const description = "Review the current changes in Patch, a browser diff viewer";

const PATCHR = "patchr"; // install writes the binary's full path here
/** What `patchr review` says on stderr when a review passed: nothing is sent, so no turn starts. */
const PASSED = "The review passed.";

/** The file the agent last changed, whose repository may not be the workspace root. */
async function lastEdited(amp: PluginAPI, thread: PluginThread, cwd: string): Promise<string | undefined> {
  const done = new Set<string>();
  const limit = 20;
  for (let offset = 0; ; offset += limit) {
    const messages = await thread.messages({ from: "end", full: true, offset, limit });
    for (const message of messages.toReversed()) {
      for (const block of message.content.toReversed()) {
        if (block.type === "tool_result" && block.status === "done") done.add(block.toolUseID);
        // The call and its result can be on opposite sides of a page boundary.
        if (block.type !== "tool_use" || !done.delete(block.id)) continue;
        const files = amp.helpers.filesModifiedByToolCall({
          toolUseID: block.id,
          tool: block.name,
          input: block.input,
        });
        const last = files?.at(-1);
        if (!last) continue;
        const path = amp.helpers.filePathFromURI(last);
        if (path) return path.startsWith("~") ? path : resolve(cwd, path);
      }
    }
    if (messages.length < limit) return undefined;
  }
}

type Review = { child?: ChildProcess; url: string; status?: StatusItem };

export default function (amp: PluginAPI) {
  const open = new Map<string, Review>();

  function notify(ui: PluginUI, text: string) {
    void ui.notify(text).catch(() => undefined);
  }

  /** Sends the feedback, then lets go of the file that keeps it until then. */
  async function deliver(thread: PluginThread, ui: PluginUI, output: string) {
    let kept = "";
    try {
      const { receipt, text, file } = JSON.parse(output);
      kept = file ? ` It is kept in ${file}` : "";
      await thread.appendUserMessage({ type: "user-message", content: text });
      spawn(PATCHR, ["hook", "delivered", receipt], { stdio: "ignore" }).on("error", () => {});
    } catch (error) {
      const why = error instanceof Error ? error.message : String(error);
      notify(ui, `Your feedback was not sent (${why}).${kept}`);
    }
  }

  async function review(thread: PluginThread | undefined, typed: string, ui: PluginUI, system: PluginSystem) {
    if (!thread) {
      notify(ui, "Open a thread first to review changes with Patch.");
      return;
    }
    const current = open.get(thread.id);
    if (current) {
      // Its tab may be gone.
      if (current.url) {
        spawn(PATCHR, ["hook", "reopen", current.url], { stdio: "ignore" }).on("error", () => {});
      }
      notify(ui, current.url ? `Patch is already open at ${current.url}` : "Patch is already opening.");
      return;
    }

    const run: Review = { url: "" };
    open.set(thread.id, run);

    const cwd = system.workspaceRoot ? amp.helpers.filePathFromURI(system.workspaceRoot) : process.cwd();
    const near = await lastEdited(amp, thread, cwd).catch(() => undefined);
    if (open.get(thread.id) !== run) return;

    const args = ["review", "--typed", typed, ...(near ? ["--near", near] : [])];
    const child = spawn(PATCHR, args, { cwd, stdio: ["ignore", "pipe", "pipe"] });
    run.child = child;
    let output = "";
    let stderr = "";
    child.stdout.setEncoding("utf8").on("data", (text: string) => (output += text));
    child.stderr.setEncoding("utf8").on("data", (text: string) => {
      stderr += text;
      const url = /Patch is open at (\S+)\s/.exec(stderr)?.[1];
      if (!url || run.url || open.get(thread.id) !== run) return;
      run.url = url;
      try {
        run.status = amp.experimental?.createStatusItem?.({ text: "Patch review open", url });
      } catch {
        // Some clients have no status bar. The review link still goes to the thread.
      }
      notify(ui, `Patch is open at ${url}`);
    });

    const finish = (failure?: string) => {
      if (open.get(thread.id) !== run) return;
      open.delete(thread.id);
      run.status?.unsubscribe();
      if (failure) notify(ui, failure);
      else if (output.trim()) void deliver(thread, ui, output);
      else notify(ui, stderr.includes(PASSED) ? PASSED : "Patch closed without feedback.");
    };
    child.on("error", (error) => finish(`Could not run ${PATCHR}: ${error.message}`));
    child.on("close", (code, signal) =>
      finish(code === 0 ? undefined : stderr.trim() || `patchr ended with ${signal ?? code}.`),
    );
  }

  amp.registerCommand(
    "patch",
    {
      title: "Review changes",
      category: "Patch",
      description: "Review the current changes in Patch, a browser diff viewer",
    },
    async (ctx) => {
      await review(ctx.thread, "", ctx.ui, ctx.system);
    },
  );

  // Palette commands take no inline arguments; typed `/patch ...` or `$patch ...`
  // cancels the turn before the model runs so flags and directories work too.
  amp.on("agent.start", async (event, ctx) => {
    const match = /^[/$]patch(?:\s+([\s\S]*))?$/.exec(event.message.trim());
    if (match) {
      await ctx.thread.cancel();
      await review(ctx.thread, match[1]?.trim() ?? "", ctx.ui, ctx.system);
    }
    return {};
  });

  // The open tab keeps its comments and can copy them.
  amp.onDispose(() => {
    const runs = [...open.values()];
    open.clear();
    for (const run of runs) {
      run.status?.unsubscribe();
      run.child?.kill();
    }
  });
}
