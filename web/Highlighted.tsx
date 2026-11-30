//! A few lines of a file colored as the diff colors them, for the excerpts beside comments. They
//! are tokenized on this thread, by the same highlighter and theme as the diff's workers; until
//! then, or for a file it doesn't know, they read as plain text.

import { getFiletypeFromFileName, getSharedHighlighter, tokenStyle, type ThemedToken } from "@pierre/diffs";
import { createEffect, createSignal, For, Show } from "solid-js";
import { preferences } from "./settings.ts";
import { useTheme } from "./themes.ts";

/** Each line's tokens, or undefined when the lines can't be colored. */
async function tokenize(path: string, lines: readonly string[], theme: string) {
  const lang = getFiletypeFromFileName(path);
  if (!lang || lang === "text") return undefined;
  await useTheme(theme);
  const highlighter = await getSharedHighlighter({
    preferredHighlighter: "highlights",
    themes: [theme],
    langs: [lang],
  });
  return highlighter.codeToTokens(lines.join("\n"), { lang, theme }).tokens;
}

/** `lines` of the file at `path`, each in a span of `lineClass`. */
export function Highlighted(props: { path: string; lines: readonly string[]; lineClass: string }) {
  const [tokens, setTokens] = createSignal<ThemedToken[][] | undefined>();
  const theme = () => (preferences.dark() ? preferences.settings.darkTheme : preferences.settings.lightTheme);
  // The newest ask wins: a theme changed while the last was tokenized doesn't paint over it.
  let turn = 0;
  createEffect(
    () => [props.path, props.lines.join("\n"), theme()] as const,
    ([path, , theme]) => {
      const mine = ++turn;
      const lines = props.lines;
      tokenize(path, lines, theme).then(
        (found) => mine === turn && setTokens(found),
        () => mine === turn && setTokens(undefined),
      );
    },
  );
  return (
    <For each={props.lines}>
      {(line, at) => (
        <span class={props.lineClass}>
          {/* A blank line has no tokens, and keeps its height as a space. */}
          <Show when={tokens()?.[at()]?.length ? tokens()![at()] : undefined} fallback={line || " "}>
            {(row) => (
              <For each={row()}>{(token) => <span style={tokenStyle(token)}>{token.content}</span>}</For>
            )}
          </Show>
        </span>
      )}
    </For>
  );
}
