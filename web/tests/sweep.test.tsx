import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { sweepable } from "../sweep.ts";

// Twenty rows of 26px in a list that shows five, from 100 down.
const ROW = 26;
const TOP = 100;
let list: HTMLUListElement;
const went: string[] = [];

beforeEach(() => {
  vi.useFakeTimers();
  went.length = 0;
  list = document.createElement("ul");
  list.innerHTML = Array.from({ length: 20 }, (_, at) => `<li data-change="${at}"></li>`).join("");
  document.body.append(list);
  list.getBoundingClientRect = () => new DOMRect(0, TOP, 200, 5 * ROW);
  [...list.children].forEach((row, at) => {
    row.getBoundingClientRect = () => new DOMRect(0, TOP + at * ROW - list.scrollTop, 200, ROW);
  });
  sweepable(list, {
    rows: "[data-change]",
    over: (first, last) => went.push(`${first.dataset["change"]}-${last.dataset["change"]}`),
    done: (taken) => went.push(taken ? "taken" : "left"),
  });
});
afterEach(() => {
  window.dispatchEvent(new PointerEvent("pointercancel", { pointerId: 1 }));
  list.remove();
  vi.useRealTimers();
});

const send = (
  type: string,
  row: number,
  pointerType: string,
  target: EventTarget = window,
  more: PointerEventInit = {},
) =>
  target.dispatchEvent(
    new PointerEvent(type, {
      bubbles: true,
      buttons: 1,
      pointerId: 1,
      isPrimary: true,
      pointerType,
      clientY: TOP + row * ROW + ROW / 2,
      ...more,
    }),
  );
/** Whether the list may scroll under a finger that moves now. */
const scrolls = () => list.dispatchEvent(new Event("touchmove", { cancelable: true }));

test("a mouse takes every row to the one it is let go on, and leaves a click be", () => {
  send("pointerdown", 1, "mouse", list.children[1]!);
  send("pointermove", 3, "mouse");
  send("pointerup", 3, "mouse");
  expect(went).toEqual(["1-3", "taken"]);
  went.length = 0;
  send("pointerdown", 1, "mouse", list.children[1]!);
  send("pointerup", 1, "mouse");
  expect(went).toEqual([]);
});

test("a finger scrolls, unless it was held first: then the list stays, and it chooses", () => {
  send("pointerdown", 1, "touch", list.children[1]!);
  send("pointermove", 2, "touch");
  vi.advanceTimersByTime(1000);
  expect(scrolls()).toBe(true);
  expect(went).toEqual([]);

  send("pointerdown", 1, "touch", list.children[1]!);
  expect(scrolls()).toBe(true);
  vi.advanceTimersByTime(400);
  expect(scrolls()).toBe(false);
  send("pointermove", 2, "touch");
  send("pointerup", 2, "touch");
  expect(went).toEqual(["1-1", "1-2", "taken"]);
  // The touch is no click as well, and the next may scroll.
  expect(list.dispatchEvent(new Event("touchend", { cancelable: true }))).toBe(false);
  expect(scrolls()).toBe(true);

  // Its end may not be heard, where what it chose took the row away: any touch after it is its own.
  send("pointerdown", 1, "touch", list.children[1]!);
  vi.advanceTimersByTime(400);
  send("pointerup", 1, "touch");
  send("pointerdown", 1, "touch", list);
  expect(scrolls()).toBe(true);
});

test("Escape calls it off, for what it is let go on too, and closes nothing else", () => {
  const heard: string[] = [];
  const hear = (event: Event) => heard.push(event.type);
  document.addEventListener("keydown", hear);
  list.addEventListener("click", hear);
  const escape = () =>
    list.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  send("pointerdown", 1, "mouse", list.children[1]!);
  send("pointermove", 3, "mouse");
  escape();
  expect(went).toEqual(["1-3", "left"]);
  // Back on its first row, where letting go is a click.
  send("pointermove", 1, "mouse");
  send("pointerup", 1, "mouse");
  (list.children[1] as HTMLElement).click();
  expect([went.length, heard]).toEqual([2, []]);
  vi.advanceTimersByTime(1);
  (list.children[1] as HTMLElement).click();
  escape();
  expect(heard).toEqual(["click", "keydown"]);
  document.removeEventListener("keydown", hear);
});

test("past the list's edge it scrolls on, and the rows that come are taken", () => {
  send("pointerdown", 1, "mouse", list.children[1]!);
  send("pointermove", 9, "mouse");
  expect(went).toEqual(["1-4"]);
  vi.advanceTimersByTime(300);
  expect(list.scrollTop).toBeGreaterThan(ROW);
  expect(went.length).toBeGreaterThan(2);
  send("pointerup", 9, "mouse");
  const still = list.scrollTop;
  vi.advanceTimersByTime(300);
  expect(list.scrollTop).toBe(still);
});

test("a wheel takes the rows it brings under the pointer", () => {
  send("pointerdown", 1, "mouse", list.children[1]!);
  send("pointermove", 2, "mouse");
  list.scrollTop = 3 * ROW;
  vi.advanceTimersByTime(50);
  expect(went).toEqual(["1-2", "1-5"]);
});

test("a mouse let go unheard, as over a menu of the system's, drags no more", () => {
  send("pointerdown", 1, "mouse", list.children[1]!);
  send("pointermove", 3, "mouse");
  send("pointermove", 4, "mouse", window, { buttons: 0 });
  send("pointerup", 4, "mouse");
  expect(went).toEqual(["1-3", "left"]);
  // Control with a press asks for that menu.
  send("pointerdown", 1, "mouse", list.children[1]!, { ctrlKey: true });
  send("pointermove", 3, "mouse");
  expect(went).toHaveLength(2);
});
