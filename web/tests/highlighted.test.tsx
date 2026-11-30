import { expect, test } from "vitest";
import { Highlighted } from "../Highlighted.tsx";
import { mount, settle } from "./dom.tsx";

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
