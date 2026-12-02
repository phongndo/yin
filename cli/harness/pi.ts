// Pi and Oh My Pi's `/yin`, written by `yin install`: runs `yin review`
// beside the session instead of inside a model turn, then sends the feedback as
// the user's message. No model or shell timeout is involved while the review is open.
import { type ChildProcess, spawn } from "node:child_process";
import { resolve } from "node:path";
import type { ExtensionAPI, ExtensionCommandContext } from "@earendil-works/pi-coding-agent";

const YIN = "yin"; // install writes the binary's full path here
const EDITS = new Set(["edit", "write", "ast_edit"]);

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

/** The file the agent last changed, whose repository may not be where Pi started. */
function lastEdited(ctx: ExtensionCommandContext): string | undefined {
  const pending = new Map<string, { name: string; arguments: Record<string, unknown> }>();
  let last: string | undefined;
  function remember(path: unknown, cwd = ctx.cwd) {
    if (typeof path === "string" && path && !/^\w+:\/\//.test(path)) {
      last = path.startsWith("~") ? path : resolve(cwd, path);
    }
  }
  for (const entry of ctx.sessionManager.getBranch()) {
    if (entry.type !== "message") continue;
    const { message } = entry;
    if (message.role === "assistant") {
      for (const part of message.content) {
        if (part.type === "toolCall" && EDITS.has(part.name)) pending.set(part.id, part);
      }
    }
    if (message.role !== "toolResult") continue;
    const call = pending.get(message.toolCallId);
    pending.delete(message.toolCallId);
    for (const nested of message.nestedCalls?.calls ?? []) {
      if (nested.status === "ok" && EDITS.has(nested.name)) remember(nested.arguments?.path);
    }
    if (message.isError) continue;
    const details = message.details;
    switch (message.toolName ?? call?.name) {
      case "ast_edit":
        if (details?.applied) remember(details.files?.at(-1), details.cwd);
        break;
      case "edit":
        if (details?.perFileResults) {
          remember(details.perFileResults.findLast((file) => !file.isError)?.path);
        } else {
          remember(details?.path ?? call?.arguments.path);
        }
        break;
      case "write":
        if (!details?.touchesNoFiles) remember(details?.resolvedPath ?? call?.arguments.path);
        break;
    }
  }
  return last;
}

export default function (pi: ExtensionAPI) {
  let open: { child: ChildProcess; url: string } | undefined;
  const spawnPiped = (args: string[], cwd: string) =>
    spawn(YIN, args, { cwd, stdio: ["ignore", "pipe", "pipe"] });

  function notify(ctx: ExtensionCommandContext, text: string, type: "info" | "warning" | "error") {
    ctx.ui.notify(text, type);
  }

  /** Sends the feedback, then lets go of the file that keeps it until then. */
  async function deliver(
    ctx: ExtensionCommandContext,
    { text, receipt, file }: Ended & { event: "feedback" },
  ) {
    try {
      // followUp only matters while the agent is working; when idle this starts a turn.
      await pi.sendUserMessage(text, { deliverAs: "followUp" });
      spawn(YIN, ["hook", "delivered", receipt], { stdio: "ignore" }).on("error", () => {});
    } catch (error) {
      const why = error instanceof Error ? error.message : String(error);
      notify(ctx, `Your feedback was not sent (${why}).${file ? ` It is kept in ${file}` : ""}`, "error");
    }
  }

  function review(typed: string, ctx: ExtensionCommandContext) {
    const near = lastEdited(ctx);
    const args = ["review", "--typed", typed, "--events", ...(near ? ["--near", near] : [])];
    let child: ReturnType<typeof spawnPiped>;
    try {
      child = spawnPiped(args, ctx.cwd);
    } catch (error) {
      // Thrown at once (a NUL in what was typed): said, like a review that could not start.
      notify(ctx, `Could not run ${YIN}: ${error instanceof Error ? error.message : String(error)}`, "error");
      return;
    }
    const run = { child, url: "" };
    open = run;
    let end: Ended | undefined;
    let stderr = "";
    child.stderr.setEncoding("utf8").on("data", (text: string) => (stderr += text));
    readEvents(child.stdout, (event) => {
      if (event.event !== "open") end = event;
      else if (open === run) {
        run.url = event.url;
        notify(ctx, `Yin is open at ${event.url}`, "info");
        ctx.ui.setStatus("yin", "Yin review open");
      }
    });
    const finish = async (failure?: string) => {
      // After a reload or session switch this ctx is stale and must not be used.
      if (open !== run) return;
      open = undefined;
      ctx.ui.setStatus("yin", undefined);
      if (failure) notify(ctx, failure, "error");
      else if (end?.event === "feedback") await deliver(ctx, end);
      else notify(ctx, outcome(end), "info");
    };
    child.on("error", (error) => void finish(`Could not run ${YIN}: ${error.message}`));
    child.on(
      "close",
      (code, signal) =>
        void finish(code === 0 ? undefined : stderr.trim() || `yin ended with ${signal ?? code}.`),
    );
  }

  pi.registerCommand("yin", {
    description: "Review the current changes in Yin, a browser diff viewer",
    handler: async (typed, ctx) => {
      // A run nobody is at (`pi -p`) has no one to review.
      if (!ctx.hasUI) {
        console.error("Yin needs an interactive session.");
        return;
      }
      if (open) {
        // Its tab may be gone.
        if (open.url) spawn(YIN, ["hook", "reopen", open.url], { stdio: "ignore" }).on("error", () => {});
        notify(ctx, open.url ? `Yin is already open at ${open.url}` : "Yin is already opening.", "warning");
        return;
      }
      void review(typed, ctx);
    },
  });

  // The open tab keeps its comments and can copy them.
  pi.on("session_shutdown", () => {
    const run = open;
    open = undefined;
    run?.child.kill();
  });
}
