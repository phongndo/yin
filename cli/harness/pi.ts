// Pi and Oh My Pi's `/patch`, written by `patchr install`: runs `patchr review`
// beside the session instead of inside a model turn, then sends the feedback as
// the user's message. No model or shell timeout is involved while the review is open.
import { type ChildProcess, spawn } from "node:child_process";
import { resolve } from "node:path";
import type { ExtensionAPI, ExtensionCommandContext } from "@earendil-works/pi-coding-agent";

const PATCHR = "patchr"; // install writes the binary's full path here
/** What `patchr review` says on stderr when a review passed: nothing is sent, so no turn starts. */
const PASSED = "The review passed.";
const EDITS = new Set(["edit", "write", "ast_edit"]);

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
    for (const call of message.nestedCalls?.calls ?? []) {
      if (call.status === "ok" && EDITS.has(call.name)) remember(call.arguments?.path);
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

  function notify(ctx: ExtensionCommandContext, text: string, type: "info" | "warning" | "error") {
    if (ctx.hasUI) ctx.ui.notify(text, type);
    else console.error(text);
  }

  /** Sends the feedback, then lets go of the file that keeps it until then. */
  async function deliver(ctx: ExtensionCommandContext, output: string) {
    let kept = "";
    try {
      const { receipt, text, file } = JSON.parse(output);
      kept = file ? ` It is kept in ${file}` : "";
      // followUp only matters while the agent is working; when idle this starts a turn.
      await pi.sendUserMessage(text, { deliverAs: "followUp" });
      spawn(PATCHR, ["hook", "delivered", receipt], { stdio: "ignore" }).on("error", () => {});
    } catch (error) {
      const why = error instanceof Error ? error.message : String(error);
      notify(ctx, `Your feedback was not sent (${why}).${kept}`, "error");
    }
  }

  function review(typed: string, ctx: ExtensionCommandContext): Promise<void> {
    const near = lastEdited(ctx);
    const args = ["review", "--typed", typed, ...(near ? ["--near", near] : [])];
    const child = spawn(PATCHR, args, { cwd: ctx.cwd, stdio: ["ignore", "pipe", "pipe"] });
    const run = { child, url: "" };
    open = run;
    let output = "";
    let stderr = "";
    child.stdout.setEncoding("utf8").on("data", (text: string) => (output += text));
    child.stderr.setEncoding("utf8").on("data", (text: string) => {
      stderr += text;
      const url = /Patch is open at (\S+)\s/.exec(stderr)?.[1];
      if (!url || run.url || open !== run) return;
      run.url = url;
      notify(ctx, `Patch is open at ${url}`, "info");
      ctx.ui.setStatus("patch", "Patch review open");
    });

    return new Promise((done) => {
      const finish = async (failure?: string) => {
        // After a reload or session switch this ctx is stale and must not be used.
        if (open === run) {
          open = undefined;
          ctx.ui.setStatus("patch", undefined);
          if (failure) notify(ctx, failure, "error");
          else if (output.trim()) await deliver(ctx, output);
          else notify(ctx, stderr.includes(PASSED) ? PASSED : "Patch closed without feedback.", "info");
        }
        done();
      };
      child.on("error", (error) => {
        void finish(`Could not run ${PATCHR}: ${error.message}`);
      });
      child.on("close", (code, signal) => {
        void finish(code === 0 ? undefined : stderr.trim() || `patchr ended with ${signal ?? code}.`);
      });
    });
  }

  pi.registerCommand("patch", {
    description: "Review the current changes in Patch, a browser diff viewer",
    handler: async (typed, ctx) => {
      if (open) {
        // Its tab may be gone.
        if (open.url) spawn(PATCHR, ["hook", "reopen", open.url], { stdio: "ignore" }).on("error", () => {});
        notify(
          ctx,
          open.url ? `Patch is already open at ${open.url}` : "Patch is already opening.",
          "warning",
        );
        return;
      }
      const done = review(typed, ctx);
      // Without a UI, Pi exits once the command returns: wait out the review and the turn it starts.
      if (ctx.hasUI) return;
      await done;
      await new Promise((started) => setTimeout(started, 250)); // sendUserMessage starts its run later
      await ctx.waitForIdle();
    },
  });

  // The open tab keeps its comments and can copy them.
  pi.on("session_shutdown", () => {
    const run = open;
    open = undefined;
    run?.child.kill();
  });
}
