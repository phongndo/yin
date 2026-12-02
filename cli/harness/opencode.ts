// OpenCode 2's `/yin`, written by `yin install`: runs `yin review`
// beside the session instead of inside a model turn, then sends the feedback as
// the user's message. Plugins run in OpenCode's background service, so the
// directory is the session's, never this process's.
import { type ChildProcess, spawn } from "node:child_process";
import { resolve } from "node:path";
import type { Plugin } from "@opencode/plugin";

const YIN = "yin"; // install writes the binary's full path here
const EDITS = new Set(["edit", "write", "patch", "apply_patch"]);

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

type Context = Parameters<Plugin.Plugin["setup"]>[0];

/** The file the agent last changed, whose repository may not be the session's. */
async function lastEdited(ctx: Context, sessionID: string, cwd: string): Promise<string | undefined> {
  const messages = await ctx.session.context({ sessionID });
  for (const message of messages.toReversed()) {
    if (message.type !== "assistant") continue;
    for (const part of message.content.toReversed()) {
      if (part.type !== "tool" || !EDITS.has(part.name) || part.state.status !== "completed") continue;
      const { filePath, path = filePath, patchText } = part.state.input;
      const patched =
        typeof patchText === "string"
          ? [...patchText.matchAll(/^\*\*\* (?:(?:Add|Update|Delete) File|Move to): (.+)$/gm)].at(-1)?.[1]
          : undefined;
      const file = typeof path === "string" ? path : patched;
      if (file) return resolve(cwd, file.trim());
    }
  }
  return undefined;
}

const spawnPiped = (args: string[], cwd: string) =>
  spawn(YIN, args, { cwd, stdio: ["ignore", "pipe", "pipe"] });

export default {
  id: "yin",
  setup: async (ctx: Context) => {
    // A run's child is there once it has started; until then the run only marks it opening.
    const open = new Map<string, { child?: ChildProcess; url: string }>();

    // Shown in the session without starting a turn, and kept from the model below. In a running
    // turn the notice would make the model answer it, so it waits for the end.
    async function notice(sessionID: string, text: string, current = () => true) {
      await ctx.session.wait({ sessionID }).catch(() => undefined);
      if (!current()) return;
      await ctx.session
        .synthetic({ sessionID, text, description: text, metadata: { yin: "notice" }, resume: false })
        .catch(() => undefined);
    }

    await ctx.session.hook("context", (request) => {
      const kept = request.messages.filter((message) => message.metadata?.yin !== "notice");
      // A request must not end with the model's own words.
      if (kept.at(-1)?.role !== "assistant") request.messages = kept;
    });

    /** Sends the feedback, then lets go of the file that keeps it until then. */
    async function deliver(sessionID: string, { text, receipt, file }: Ended & { event: "feedback" }) {
      try {
        const idle = await Promise.race([
          ctx.session.wait({ sessionID }).then(
            () => true,
            () => false,
          ),
          new Promise<boolean>((resolve) => setTimeout(resolve, 250, false)),
        ]);
        // While the agent works OpenCode stores the queued message for after it. Once idle, steering
        // takes a waiting notice along; queued, each would get a turn of its own.
        await ctx.session.prompt({ sessionID, text, delivery: idle ? "steer" : "queue" });
        spawn(YIN, ["hook", "delivered", receipt], { stdio: "ignore" }).on("error", () => {});
      } catch (error) {
        const why = error instanceof Error ? error.message : String(error);
        await notice(
          sessionID,
          `Your feedback was not sent (${why}).${file ? ` It is kept in ${file}` : ""}`,
        );
      }
    }

    async function review(sessionID: string, typed: string) {
      const current = open.get(sessionID);
      if (current) {
        // Its tab may be gone.
        if (current.url)
          spawn(YIN, ["hook", "reopen", current.url], { stdio: "ignore" }).on("error", () => {});
        await notice(
          sessionID,
          current.url ? `Yin is already open at ${current.url}` : "Yin is already opening.",
        );
        return;
      }
      const run: { child?: ChildProcess; url: string } = { url: "" };
      open.set(sessionID, run);
      const session = await ctx.session.get({ sessionID }).catch(() => undefined);
      const cwd = session?.location?.directory ?? ctx.location.directory;
      const near = await lastEdited(ctx, sessionID, cwd).catch(() => undefined);
      if (open.get(sessionID) !== run) return; // the plugin was unloaded meanwhile
      const args = ["review", "--typed", typed, "--events", ...(near ? ["--near", near] : [])];
      let child: ReturnType<typeof spawnPiped>;
      try {
        child = spawnPiped(args, cwd);
      } catch (error) {
        // Thrown at once (a NUL in what was typed), it would leave the review marked as opening.
        open.delete(sessionID);
        await notice(
          sessionID,
          `Could not run ${YIN}: ${error instanceof Error ? error.message : String(error)}`,
        );
        return;
      }
      run.child = child;
      let end: Ended | undefined;
      let stderr = "";
      child.stderr.setEncoding("utf8").on("data", (text: string) => (stderr += text));
      readEvents(child.stdout, (event) => {
        if (event.event !== "open") end = event;
        else if (open.get(sessionID) === run) {
          run.url = event.url;
          void notice(sessionID, `Yin is open at ${event.url}`, () => open.get(sessionID) === run);
        }
      });
      const finish = (failure?: string) => {
        if (open.get(sessionID) !== run) return;
        open.delete(sessionID);
        if (failure) void notice(sessionID, failure);
        else if (end?.event === "feedback") void deliver(sessionID, end);
        else void notice(sessionID, outcome(end));
      };
      child.on("error", (error) => finish(`Could not run ${YIN}: ${error.message}`));
      child.on("close", (code, signal) =>
        finish(code === 0 ? undefined : stderr.trim() || `yin ended with ${signal ?? code}.`),
      );
    }

    await ctx.command.transform((commands) =>
      commands.add({
        name: "yin",
        description: "Review the current changes in Yin, a browser diff viewer",
        // Not awaited: the session stays free while the review is open.
        execute: async ({ sessionID, prompt }) => void review(sessionID, prompt.text),
      }),
    );

    return () => {
      const runs = [...open.values()];
      open.clear();
      for (const run of runs) run.child?.kill();
    };
  },
};
