// Amp's `/yin`, written by `yin install`: runs `yin review` beside the
// thread instead of inside a model turn, then appends the feedback as the
// user's message. Plugins run in a shared Bun process across threads.
import { type ChildProcess, spawn } from "node:child_process";
import { resolve } from "node:path";
import type { PluginAPI, PluginSystem, PluginThread, PluginUI, StatusItem } from "@ampcode/plugin";

export const description = "Review the current changes in Yin, a browser diff viewer";

const YIN = "yin"; // install writes the binary's full path here

/** How a review ended, as `yin review --events` says on its last line of stdout. */
type Ended =
  | { event: "feedback"; text: string; receipt: string; file?: string }
  | { event: "passed" }
  | { event: "closed" }
  | { event: "help"; text: string };
type Event = { event: "open"; url: string } | Ended;

/** What the user is told when a review ends with nothing to send. */
function outcome(end: Ended | undefined) {
  if (end?.event === "help") return end.text;
  if (end?.event === "passed") return "The review passed.";
  if (end?.event === "closed") return "Yin closed without feedback.";
  return "Yin ended without an answer.";
}

/** Calls `on` with each event yin writes on stdout, one JSON object per line. */
function readEvents(stdout: NodeJS.ReadableStream, on: (event: Event) => void) {
  // A line's pieces so far: each chunk is searched once, however long the line.
  let pieces: string[] = [];
  stdout.setEncoding("utf8").on("data", (text: string) => {
    let start = 0;
    for (let at = text.indexOf("\n"); at >= 0; at = text.indexOf("\n", start)) {
      pieces.push(text.slice(start, at));
      const line = pieces.join("");
      pieces = [];
      start = at + 1;
      let event: Event;
      try {
        event = JSON.parse(line);
      } catch {
        continue; // not an event: yin writes nothing else there
      }
      on(event);
    }
    pieces.push(text.slice(start));
  });
}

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

const spawnPiped = (args: string[], cwd: string) =>
  spawn(YIN, args, { cwd, stdio: ["ignore", "pipe", "pipe"] });

export default function (amp: PluginAPI) {
  const open = new Map<string, Review>();

  function notify(ui: PluginUI, text: string) {
    void ui.notify(text).catch(() => undefined);
  }

  /** Sends the feedback, then lets go of the file that keeps it until then. */
  async function deliver(
    thread: PluginThread,
    ui: PluginUI,
    { text, receipt, file }: Ended & { event: "feedback" },
  ) {
    try {
      await thread.appendUserMessage({ type: "user-message", content: text });
      spawn(YIN, ["hook", "delivered", receipt], { stdio: "ignore" }).on("error", () => {});
    } catch (error) {
      const why = error instanceof Error ? error.message : String(error);
      notify(ui, `Your feedback was not sent (${why}).${file ? ` It is kept in ${file}` : ""}`);
    }
  }

  async function review(thread: PluginThread | undefined, typed: string, ui: PluginUI, system: PluginSystem) {
    if (!thread) {
      notify(ui, "Open a thread first to review changes with Yin.");
      return;
    }
    const current = open.get(thread.id);
    if (current) {
      // Its tab may be gone.
      if (current.url) {
        spawn(YIN, ["hook", "reopen", current.url], { stdio: "ignore" }).on("error", () => {});
      }
      notify(ui, current.url ? `Yin is already open at ${current.url}` : "Yin is already opening.");
      return;
    }

    // Before the review is marked as opening: a throw here must not leave it marked for good.
    const cwd = system.workspaceRoot ? amp.helpers.filePathFromURI(system.workspaceRoot) : process.cwd();
    const run: Review = { url: "" };
    open.set(thread.id, run);

    const near = await lastEdited(amp, thread, cwd).catch(() => undefined);
    if (open.get(thread.id) !== run) return;

    const args = ["review", "--typed", typed, "--events", ...(near ? ["--near", near] : [])];
    let child: ReturnType<typeof spawnPiped>;
    try {
      child = spawnPiped(args, cwd);
    } catch (error) {
      // Thrown at once (a NUL in what was typed), it would leave the review marked as opening.
      open.delete(thread.id);
      notify(ui, `Could not run ${YIN}: ${error instanceof Error ? error.message : String(error)}`);
      return;
    }
    run.child = child;
    let end: Ended | undefined;
    let stderr = "";
    child.stderr.setEncoding("utf8").on("data", (text: string) => (stderr += text));
    readEvents(child.stdout, (event) => {
      if (event.event !== "open") end = event;
      else if (open.get(thread.id) === run) {
        run.url = event.url;
        try {
          run.status = amp.experimental?.createStatusItem?.({ text: "Yin review open", url: event.url });
        } catch {
          // Some clients have no status bar. The review link still goes to the thread.
        }
        notify(ui, `Yin is open at ${event.url}`);
      }
    });

    const finish = (failure?: string) => {
      if (open.get(thread.id) !== run) return;
      open.delete(thread.id);
      run.status?.unsubscribe();
      if (failure) notify(ui, failure);
      else if (end?.event === "feedback") void deliver(thread, ui, end);
      else notify(ui, outcome(end));
    };
    child.on("error", (error) => finish(`Could not run ${YIN}: ${error.message}`));
    child.on("close", (code, signal) =>
      finish(code === 0 ? undefined : stderr.trim() || `yin ended with ${signal ?? code}.`),
    );
  }

  amp.registerCommand(
    "yin",
    {
      title: "Review changes",
      category: "Yin",
      description,
    },
    async (ctx) => {
      await review(ctx.thread, "", ctx.ui, ctx.system);
    },
  );

  // Palette commands take no inline arguments; typed `/yin ...` or `$yin ...`
  // cancels the turn before the model runs so flags and directories work too.
  amp.on("agent.start", async (event, ctx) => {
    const match = /^[/$]yin(?:\s+([\s\S]*))?$/.exec(event.message.trim());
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
