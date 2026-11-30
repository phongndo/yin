import { expect, test, vi } from "vitest";

test("a hand-edited settings file cannot break the page", async () => {
  vi.stubGlobal("fetch", async () => new Response("{}"));
  window.__YIN_SETTINGS__ = {
    keys: { refresh: "Mod+R", finish: 4 },
    lightColors: null,
    darkColors: [],
    layout: "sideways",
    colorScheme: "dark",
    textSize: Infinity,
    wrap: "yes",
    constructor: "x",
    toString: 1,
  };
  const { preferences, defaults } = await import("../settings.ts");
  const { settings } = preferences;
  expect(settings.keys).toEqual({ refresh: "Mod+R" });
  expect(settings.lightColors).toEqual(defaults.lightColors);
  expect(settings.darkColors).toEqual(defaults.darkColors);
  expect(settings.layout).toBe(defaults.layout);
  expect(settings.colorScheme).toBe("dark");
  expect(settings.textSize).toBe(defaults.textSize);
  expect(settings.wrap).toBe(defaults.wrap);
  expect(Object.hasOwn(settings, "constructor")).toBe(false);
});
