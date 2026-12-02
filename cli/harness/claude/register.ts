// Claude Code's `/yin`, written by `yin install`: answers the command
// itself and runs `yin review` beside the session, then submits the feedback
// as the user's prompt. Only a session someone is at has the command.
import type { CommandRunResult, EngineInterface, Register } from "claude-code";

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

/** Submits the feedback, then lets go of the file that keeps it until then. */
async function deliver($: EngineInterface, { text, receipt, file }: Ended & { event: "feedback" }) {
  let why = "";
  const kept = file ? ` It is kept in ${file}` : "";
  try {
    const sent = await $.prompt.submit({ text, asUser: true });
    if (sent.drop === undefined) {
      await $.process.run([YIN, "hook", "delivered", receipt]).catch(() => undefined);
      return;
    }
    why = sent.drop;
  } catch (error) {
    why = error instanceof Error ? error.message : String(error);
  }
  $.ui.toast(`Your feedback was not sent (${why}).${kept}`);
}

/** The command's answer, for the user only. In a running turn the model would read its text. */
function answerWith($: EngineInterface, text: string, working: boolean): CommandRunResult {
  if (!working) return { text, isTextDisplayOnly: true };
  $.ui.toast(text);
  return {};
}

export const register: Register = (on) => {
  let working = false;
  let open: { url: string } | undefined;

  on("session.start", async ($, e, next) => {
    // Immediate: it opens at once, even while a turn is running.
    if (e.isInteractive) {
      await $.command.register({
        name: "yin",
        description: "Review the current changes in Yin, a browser diff viewer",
        argumentHint: "[directory] [uncommitted | last n | commit rev | pr number | help]",
        immediate: true,
      });
    }
    return next(e);
  });

  on("turn.start", ($, e, next) => {
    working ||= !e.agentId;
    return next(e);
  });
  on("turn.complete", ($, e, next) => {
    working &&= !!e.agentId; // a subagent's turn ends inside the main one
    return next(e);
  });

  on("command.run", { command: "yin" }, async ($, e) => {
    if (open) {
      // Read before waiting: the review may end meanwhile, and `open` go with it.
      const { url } = open;
      // Its tab may be gone.
      if (url) await $.process.run([YIN, "hook", "reopen", url]).catch(() => undefined);
      return answerWith($, url ? `Yin is already open at ${url}` : "Yin is already opening.", working);
    }
    const run = { url: "" };
    open = run;

    // The file the agent last changed, whose repository may not be the session's.
    // A failure here must not leave the command marked as opening for good.
    const messages = await $.session.messages({ last: 400 }).catch(() => []);
    let near: unknown;
    try {
      near = ("deny" in messages ? [] : messages)
        .flatMap((message) => message.toolUses ?? [])
        .filter((use) => ["Edit", "Write", "NotebookEdit"].includes(use.tool))
        .filter((use) => use.text !== undefined && !use.isError)
        .map((use) => use.input?.file_path ?? use.input?.notebook_path)
        .findLast((path) => typeof path === "string");
    } catch {
      // Messages of a shape this does not know: the review opens without the hint.
    }
    const argv = [
      YIN,
      "review",
      "--typed",
      e.args,
      "--events",
      ...(typeof near === "string" ? ["--near", near] : []),
    ];

    const text = await new Promise<string>((answer) => {
      void (async () => {
        // A line's pieces so far: each chunk is searched once, however long the line.
        let pieces: string[] = [];
        let end: Ended | undefined;
        let stderr = "";
        let failure = "";
        // Each event yin writes on stdout, one JSON object per line.
        const read = (event: Event) => {
          if (event.event !== "open") end = event;
          else if (!run.url) {
            run.url = event.url;
            $.ui.status(`Yin review open at ${event.url}`);
            answer(`Yin is open at ${event.url}`);
          }
        };
        try {
          const child = $.process.spawn({ argv });
          for (;;) {
            const piece = await child.next();
            if (piece.done) {
              const { code, signal } = piece.value;
              if (code !== 0) failure = stderr.trim() || `yin ended with ${signal ?? code}.`;
              break;
            }
            if (piece.value.stream === "stderr") {
              stderr += piece.value.text;
              continue;
            }
            const text = piece.value.text;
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
              read(event);
            }
            pieces.push(text.slice(start));
          }
        } catch (error) {
          failure = `Could not run ${YIN}: ${error instanceof Error ? error.message : String(error)}`;
        }
        open = undefined;
        $.ui.status(undefined);
        // The command has answered once the URL is known; later news is a toast.
        if (!run.url) answer(failure || (end ? outcome(end) : "Yin ended before it opened a review."));
        else if (failure) $.ui.toast(failure);
        else if (end?.event === "feedback") await deliver($, end);
        else $.ui.toast(outcome(end));
      })();
    });
    return answerWith($, text, working);
  });
};
