import { checkServer, mount } from "@ui-sdk/core/testing";
import { expect, test } from "vitest";
import { splitter } from "../splitter.ts";

const markup = `<root aria-label="Resize"></root>`;
const options = { defaultValue: 280, min: 180, max: 700 };

test("is a named separator that reports its bounds", () => {
  const view = mount(splitter, options, markup);
  try {
    const root = view.part("root")!;
    for (const [name, value] of Object.entries({
      role: "separator",
      "aria-label": "Resize",
      "aria-orientation": "vertical",
      "aria-valuenow": "280",
      "aria-valuemin": "180",
      "aria-valuemax": "700",
      tabindex: "0",
    }))
      expect(root.getAttribute(name), name).toBe(value);
    expect(root.hasAttribute("data-dragging")).toBe(false);
    expect(root.hasAttribute("aria-disabled")).toBe(false);
  } finally {
    view.unmount();
  }
});

test("arrows, Shift, Alt, Home and End move it within its bounds and commit", async () => {
  const committed: number[] = [];
  const view = mount(
    splitter,
    { ...options, onValueCommit: (value: number) => committed.push(value) },
    markup,
  );
  try {
    await view.keys("Tab", "ArrowRight");
    expect(view.state.value).toBe(296);
    expect(view.changes.at(-1)).toMatchObject({ key: "value", source: "keyboard", reason: "step-key" });
    await view.keys("ArrowLeft", "Shift+ArrowRight", "Alt+ArrowLeft");
    expect(view.state.value).toBe(343);
    await view.keys("End", "ArrowRight");
    expect(view.state.value).toBe(700);
    await view.keys("Home", "ArrowLeft");
    expect(view.state.value).toBe(180);
    expect(committed).toEqual([296, 280, 344, 343, 700, 180]);
  } finally {
    view.unmount();
  }
});

test("on the right side the arrows move the edge, so Left widens the panel", async () => {
  const view = mount(splitter, { ...options, side: "right" }, markup);
  try {
    await view.keys("Tab", "ArrowLeft");
    expect(view.state.value).toBe(296);
    await view.keys("ArrowRight", "ArrowRight");
    expect(view.state.value).toBe(264);
  } finally {
    view.unmount();
  }
});

test("Up and Down are left to the page", async () => {
  const view = mount(splitter, options, markup);
  try {
    await view.keys("Tab", "ArrowUp", "ArrowDown");
    expect(view.state.value).toBe(280);
    expect(view.changes).toHaveLength(0);
  } finally {
    view.unmount();
  }
});

test("moored to the bottom it is sized by Up and Down, and leaves Alt and the sides to the page", async () => {
  const view = mount(splitter, { ...options, side: "bottom" }, markup);
  try {
    const root = view.part("root")!;
    expect(root.getAttribute("aria-orientation")).toBe("horizontal");
    await view.keys("Tab", "ArrowUp");
    expect(view.state.value).toBe(296);
    await view.keys("ArrowDown", "ArrowDown");
    expect(view.state.value).toBe(264);
    await view.keys("ArrowLeft", "ArrowRight", "Alt+ArrowUp", "Alt+Shift+ArrowDown");
    expect(view.state.value).toBe(264);
    expect(root.hasAttribute("data-at")).toBe(false);
    await view.keys("End");
    expect(root.getAttribute("data-at")).toBe("max");
    await view.keys("Home");
    expect(root.getAttribute("data-at")).toBe("min");
  } finally {
    view.unmount();
  }
});

/** Presses at 100, 100 and moves on from there, each place in a frame of its own. */
async function drag(root: HTMLElement, ...to: Array<[x: number, y: number]>) {
  const send = (type: string, [clientX, clientY]: [number, number]) =>
    root.dispatchEvent(
      new PointerEvent(type, { bubbles: true, pointerId: 1, button: 0, buttons: 1, clientX, clientY }),
    );
  send("pointerdown", [100, 100]);
  for (const place of to) {
    send("pointermove", place);
    await new Promise((resolve) => requestAnimationFrame(resolve));
  }
  return (type = "pointerup") => send(type, to.at(-1)!);
}

test.each([
  ["left", [140, 0], 320],
  ["right", [140, 0], 240],
  ["bottom", [0, 60], 320],
] as const)(
  "dragged, a panel moored to the %s follows the pointer, and is kept once",
  async (side, to, size) => {
    const committed: number[] = [];
    const onValueCommit = (value: number) => committed.push(value);
    const view = mount(splitter, { ...options, side, onValueCommit }, markup);
    try {
      const drop = await drag(view.part("root")!, [110, 110], [...to]);
      expect(view.state.value).toBe(size);
      expect(committed).toEqual([]);
      drop();
      expect(committed).toEqual([size]);
    } finally {
      view.unmount();
    }
  },
);

test("renders on the server", () => {
  checkServer(splitter, options, markup);
});
