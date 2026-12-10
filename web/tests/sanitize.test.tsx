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

test("a theme saved before it had Jujutsu's colors gets them, and keeps what was saved", async () => {
  vi.resetModules();
  vi.stubGlobal("fetch", async () => new Response("{}"));
  const { themes } = await import("../themes.gen.ts");
  const { change, workingCopy, immutable, ...before } = themes.find(
    ({ id }) => id === "gruvbox-dark-medium",
  )!.colors;
  window.__YIN_SETTINGS__ = {
    colorScheme: "dark",
    darkTheme: "gruvbox-dark-medium",
    darkColors: { ...before, chrome: "#123456" },
  };
  const { preferences } = await import("../settings.ts");
  await vi.waitFor(() => expect(preferences.settings.darkColors.change).toBe(change));
  expect(preferences.settings.darkColors).toEqual({
    ...before,
    chrome: "#123456",
    change,
    workingCopy,
    immutable,
  });
  const root = document.documentElement.style;
  await vi.waitFor(() => expect(root.getPropertyValue("--change")).toBe(change));
});
