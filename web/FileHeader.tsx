//! A file's header in the diff, the same for a diff and a whole file: fold, its icon and path,
//! what happened to it, then its counts and what can be done to it.

import { Show } from "solid-js";
import { FileIcon } from "./FileIcon.tsx";
import { Icon, statusIcons } from "./Icon.tsx";
import { previewToggles } from "./media.ts";
import { preferences } from "./settings.ts";
import { state, stats, statusOf } from "./state.ts";

const title = (word: string) => word[0]!.toUpperCase() + word.slice(1);

export function FileHeader(props: {
  name: string;
  folded: boolean;
  onFold: () => void;
  onPreview: () => void;
  onComment: () => void;
  onViewed: () => void;
}) {
  const diffFile = () => state.fileByName(props.name);
  const status = () => {
    const file = diffFile();
    return file ? statusOf(file) : undefined;
  };
  const viewed = () => state.isViewed(props.name);
  const count = () => state.commentsOn(props.name).length;
  const counts = () => {
    const file = diffFile();
    return file ? stats(file) : undefined;
  };
  const at = () => props.name.lastIndexOf("/") + 1;
  const statusLabel = () => {
    const file = diffFile();
    if (!file) return "Unchanged: not part of the change";
    const was = statusOf(file);
    return was === "renamed" ? `Renamed from ${file.prevName}` : title(was);
  };
  return (
    <div class={{ "file-head": true, viewed: viewed() }}>
      <button
        class={{ "icon-button": true, chevron: true, closed: props.folded }}
        title={props.folded ? "Show the file" : "Hide the file"}
        aria-expanded={props.folded ? "false" : "true"}
        onClick={() => props.onFold()}
      >
        <Icon name="chevronSm" />
      </button>
      <FileIcon path={props.name} />
      <span class="file-path" title={props.name}>
        <span class="file-dir">
          <bdi>{props.name.slice(0, at())}</bdi>
        </span>
        <span class="file-name">{props.name.slice(at())}</span>
      </span>
      <span
        class={["file-status", status() ? `status-${status()}` : "status-unchanged"]}
        title={statusLabel()}
      >
        <Icon name={status() ? statusIcons[status()!] : "eye"} />
        <span class="sr-only">{statusLabel()}</span>
      </span>
      <span class="file-spacer" />
      <Show when={counts()}>
        {(lines) => (
          <span class="file-counts">
            <Show when={lines().additions}>
              <span class="add">+{lines().additions}</span>
            </Show>
            <Show when={lines().deletions}>
              <span class="del">−{lines().deletions}</span>
            </Show>
          </span>
        )}
      </Show>
      {/* What only some files have goes first, so the rest line up from file to file. */}
      <Show when={diffFile() && previewToggles(diffFile()!)}>
        <button
          class="icon-button file-action"
          title={preferences.hint(
            state.isPreviewed(props.name) ? "Show the code" : "Show the preview",
            "preview",
          )}
          aria-label={state.isPreviewed(props.name) ? "Show the code" : "Show the preview"}
          onClick={() => props.onPreview()}
        >
          <Icon name={state.isPreviewed(props.name) ? "code" : "eye"} />
        </button>
      </Show>
      <button
        class={{ "icon-button": true, "file-action": true, counted: count() > 0 }}
        title={preferences.hint("Comment on the file", "fileComment")}
        aria-label="Comment on the file"
        onClick={() => props.onComment()}
      >
        <Icon name="comment" />
        <Show when={count()}>
          <span class="file-count">{count()}</span>
        </Show>
      </button>
      <Show when={diffFile()}>
        <button
          class={{ "icon-button": true, "file-action": true, done: viewed() }}
          title={preferences.hint(viewed() ? "Viewed · click to unmark" : "Mark viewed", "viewed")}
          aria-label="Viewed"
          aria-pressed={viewed() ? "true" : "false"}
          onClick={() => props.onViewed()}
        >
          <Icon name="checkCircle" />
        </button>
      </Show>
      <Show when={state.isBrowsing()}>
        <button
          class="icon-button file-action"
          title={preferences.hint("Back to the review", "backToReview")}
          aria-label="Back to the review"
          onClick={() => state.stopBrowsing()}
        >
          <Icon name="x" />
        </button>
      </Show>
    </div>
  );
}
