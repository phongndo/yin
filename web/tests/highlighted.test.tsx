import { getSharedHighlighter } from "@pierre/diffs";
import { createHighlighter, isEngineLoaded } from "@pierre/highlights";
import dark from "@pierre/highlights/themes/pierre-dark";
import light from "@pierre/highlights/themes/pierre-light";
import { expect, test } from "vitest";
import { Highlighted } from "../Highlighted.tsx";
import { mount, settle } from "./dom.tsx";

// patches/@pierre…highlights and …diffs: the first draw waits for no engine. Runs first, before a
// test below loads it.
test("plain text needs no engine, and reads as the engine would have it", async () => {
  const highlighter = await getSharedHighlighter({
    preferredHighlighter: "highlights",
    themes: ["pierre-dark", "pierre-light"],
    langs: ["text", "nolanguage"],
  });
  const options = {
    lang: "text",
    cssVariablePrefix: "--x-",
    defaultColor: false,
    tokenizeMaxLineLength: 9,
  } as const;
  const texts = [
    "",
    "\n",
    "a",
    "a\r\n\r\n  b\tc\n",
    "a\rb\r\r\nc\r",
    "é\n漢字😀\n\ud800x\n",
    "longer than nine\n",
  ];
  const drawn = texts.map(
    (text) =>
      highlighter.codeToTokens(text, { ...options, themes: { dark: "pierre-dark", light: "pierre-light" } })
        .tokens,
  );
  expect(isEngineLoaded()).toBe(false);
  expect(highlighter.hasLoadedLanguages(["text", "nolanguage"])).toBe(true);
  expect(highlighter.hasLoadedLanguages(["typescript"])).toBe(false);
  const engine = await createHighlighter({ langs: [], themes: [dark, light] } as never);
  expect(drawn).toEqual(
    texts.map((text) => engine.codeToTokens(text, { ...options, themes: { dark, light } } as never).tokens),
  );
  await highlighter.loadLanguages(["typescript"]);
  expect(highlighter.hasLoadedLanguages(["typescript"])).toBe(true);
  expect(isEngineLoaded()).toBe(true);
});

test("an excerpt's lines are colored as their file's language, and a blank one keeps its place", async () => {
  mount(() => <Highlighted path="src/a.ts" lines={["const answer = 42;", ""]} lineClass="line" />);
  let colored: HTMLElement[] = [];
  for (let tries = 0; tries < 50 && !colored.length; tries++) {
    await settle(20);
    colored = [...document.querySelectorAll<HTMLElement>(".line span[style]")];
  }
  const lines = [...document.querySelectorAll(".line")];
  expect(lines.map((line) => line.textContent)).toEqual(["const answer = 42;", " "]);
  // More than one color: a keyword reads unlike the name after it.
  expect(new Set(colored.map((token) => token.style.color)).size).toBeGreaterThan(1);
});

test("a file the highlighter doesn't know reads as plain text", async () => {
  mount(() => <Highlighted path="notes.unknownext" lines={["just words"]} lineClass="plain" />);
  await settle(50);
  expect(document.querySelector(".plain")?.textContent).toBe("just words");
  expect(document.querySelector(".plain span[style]")).toBeNull();
});
