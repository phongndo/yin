//! The reviewer's settings. yin keeps them in ~/.config/yin/settings.json
//! and writes them into the page, so they hold across reviews, ports and devices
//! and the first paint already uses them.

import { createEffect, createMemo, createRoot, createSignal, createStore, snapshot } from "solid-js";
import { formatForDisplay, type Hotkey } from "@tanstack/hotkeys";
import { toast } from "@ui-sdk/solid/toast";
import { definitionOf, type Action } from "./commands.ts";
import { page } from "./page.ts";
import { createSaver } from "./saver.ts";
import type { Theme } from "./themes.gen.ts";
import { defaultDark, defaultLight } from "./themes.defaults.gen.ts";

export const fontPresets = {
  ui: [
    { label: "Geist", value: '"Geist", ui-sans-serif, sans-serif' },
    { label: "System", value: 'ui-sans-serif, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif' },
    { label: "Inter", value: '"Inter", "Inter Variable", ui-sans-serif, sans-serif' },
    { label: "Helvetica", value: '"Helvetica Neue", Helvetica, Arial, sans-serif' },
  ],
  code: [
    { label: "Geist Mono", value: '"Geist Mono", ui-monospace, monospace' },
    { label: "System", value: 'ui-monospace, "SF Mono", Menlo, Consolas, monospace' },
    { label: "JetBrains Mono", value: '"JetBrains Mono", ui-monospace, monospace' },
    { label: "Fira Code", value: '"Fira Code", ui-monospace, monospace' },
    { label: "Berkeley Mono", value: '"Berkeley Mono", ui-monospace, monospace' },
    { label: "Cascadia Code", value: '"Cascadia Code", ui-monospace, monospace' },
  ],
} as const;

/** A font list whose first family can't be drawn here: not installed, and not the page's own. */
const installed = new Map<string, boolean>();
const generic = /^(ui-|system-ui$|-apple-system$|BlinkMacSystemFont$|sans-serif$|serif$|monospace$)/i;

/**
 * Whether a font list's first family is on this machine. A family the page brings itself, or a
 * generic one, always is; another is drawn beside each generic fallback, and if it measures as
 * every fallback does, the fallback is what draws. Unknown (no canvas) counts as installed.
 */
export function fontInstalled(stack: string): boolean {
  const known = installed.get(stack);
  if (known !== undefined) return known;
  const family = (stack.split(",")[0] ?? "").trim().replace(/^["']|["']$/g, "");
  const faces: Iterable<FontFace> = "fonts" in document ? document.fonts : [];
  const own = [...faces].some((face) => face.family.replace(/^["']|["']$/g, "") === family);
  let found = true;
  const context = generic.test(family) || own ? null : document.createElement("canvas").getContext("2d");
  if (context) {
    const sample = "mmmmmmmmmmlli1WQ@#&";
    found = ["monospace", "serif", "sans-serif"].some((fallback) => {
      context.font = `32px ${fallback}`;
      const width = context.measureText(sample).width;
      context.font = `32px "${family}", ${fallback}`;
      return context.measureText(sample).width !== width;
    });
  }
  installed.set(stack, found);
  return found;
}

export interface Settings {
  colorScheme: "system" | "light" | "dark";
  lightTheme: string;
  darkTheme: string;
  /** The chosen themes' colors, kept so the page paints without loading the theme catalog. */
  lightColors: Theme["colors"];
  darkColors: Theme["colors"];
  /** A CSS font-family list: a preset's value, or whatever the reviewer typed. */
  uiFont: string;
  codeFont: string;
  textSize: number;
  codeSize: number;
  uiWeight: number;
  codeWeight: number;
  /** Code line height in pixels. */
  lineHeight: number;
  ligatures: boolean;
  /** Where the file tree sits; the comments take the other side. */
  sidebarSide: "left" | "right";
  sidebarOpen: boolean;
  sidebarWidth: number;
  commentsOpen: boolean;
  commentsWidth: number;
  /** Whether the stack under the files is open, or folded to its heading. */
  stackOpen: boolean;
  /** The most its list takes, in pixels, once it is dragged; 0 until then. */
  stackHeight: number;
  /** "auto" picks split on wide windows and unified on narrow ones. */
  layout: "auto" | "split" | "unified";
  wrap: boolean;
  indicators: "bars" | "classic";
  /** How strongly changed lines and words are tinted. */
  contrast: "low" | "medium" | "high";
  wordDiff: boolean;
  foldGenerated: boolean;
  /** Whether SVG and Markdown open rendered, in place of their code; each file's header toggles it. */
  previewSvg: boolean;
  previewMarkdown: boolean;
  /** Changed files shown whole: every unchanged line unfolded, nothing to expand. */
  wholeFiles: boolean;
  /** Changed files in sections by kind: code, tests, docs, then generated. */
  groupByKind: boolean;
  /** Bindings that differ from the defaults; an empty one has no key. */
  keys: Partial<Record<Action, string>>;
}

export const defaults: Settings = {
  colorScheme: "system",
  lightTheme: defaultLight.id,
  darkTheme: defaultDark.id,
  lightColors: defaultLight.colors,
  darkColors: defaultDark.colors,
  uiFont: fontPresets.ui[0].value,
  codeFont: fontPresets.code[0].value,
  textSize: 13,
  codeSize: 13,
  uiWeight: 400,
  codeWeight: 400,
  lineHeight: 20,
  ligatures: true,
  sidebarSide: "left",
  sidebarOpen: true,
  sidebarWidth: 280,
  commentsOpen: true,
  commentsWidth: 300,
  stackOpen: true,
  stackHeight: 0,
  layout: "auto",
  wrap: true,
  indicators: "bars",
  contrast: "medium",
  wordDiff: true,
  foldGenerated: true,
  previewSvg: true,
  previewMarkdown: false,
  wholeFiles: false,
  groupByKind: true,
  keys: {},
};

declare global {
  interface Window {
    __YIN_SETTINGS__?: Record<string, unknown>;
  }
}

/** What each number may be, and how far one press moves it. */
export const ranges = {
  textSize: { min: 11, max: 17, step: 1 },
  codeSize: { min: 10, max: 20, step: 1 },
  lineHeight: { min: 14, max: 32, step: 1 },
  uiWeight: { min: 100, max: 900, step: 100 },
  codeWeight: { min: 100, max: 900, step: 100 },
} as const;
export type Numeric = keyof typeof ranges;

const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, Math.round(value)));

type Options<K extends keyof Settings> = ReadonlyArray<{ value: Settings[K]; label: string }>;

export type Choice = "colorScheme" | "sidebarSide" | "layout" | "indicators" | "contrast";

/** The settings that are one of a few words: each word, as Settings and the palette name it. */
export const options: { [K in Choice]: Options<K> } = {
  colorScheme: [
    { value: "system", label: "System" },
    { value: "light", label: "Light" },
    { value: "dark", label: "Dark" },
  ],
  sidebarSide: [
    { value: "left", label: "Left" },
    { value: "right", label: "Right" },
  ],
  layout: [
    { value: "auto", label: "Auto" },
    { value: "split", label: "Split" },
    { value: "unified", label: "Unified" },
  ],
  indicators: [
    { value: "bars", label: "Bars" },
    { value: "classic", label: "+ / −" },
  ],
  contrast: [
    { value: "low", label: "Low" },
    { value: "medium", label: "Medium" },
    { value: "high", label: "High" },
  ],
};

/** How a word setting's value reads. */
export const optionLabel = <K extends Choice>(name: K, value: Settings[K]) =>
  options[name].find((option) => option.value === value)?.label ?? String(value);

/** The sets themes come in, in the order they are listed. */
export const themeGroups = [
  { id: "pierre", label: "Pierre" },
  { id: "builtin", label: "Built-in" },
  { id: "community", label: "Community" },
  { id: "base16", label: "Base16" },
] as const;

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** Whether a saved value can stand for a setting: the default's type, and for a word one it takes. */
function fits(key: keyof Settings, value: unknown): boolean {
  const fallback = defaults[key];
  if (isRecord(fallback)) return isRecord(value);
  if (typeof fallback === "number") return typeof value === "number" && Number.isFinite(value);
  const words = Object.hasOwn(options, key)
    ? options[key as Choice].map((option) => option.value)
    : undefined;
  return typeof value === typeof fallback && (!words || (words as readonly unknown[]).includes(value));
}

/** Keeps only known keys with a value they take, so a hand-edited file cannot break the page. */
function sanitize(saved: unknown): Settings {
  const out = structuredClone(defaults) as unknown as Record<string, unknown>;
  if (isRecord(saved))
    for (const [key, value] of Object.entries(saved))
      // Its own keys alone: `constructor` or `toString` in a hand-edited file are no settings.
      if (Object.hasOwn(defaults, key) && fits(key as keyof Settings, value)) out[key] = value;
  const settings = out as unknown as Settings;
  for (const name of Object.keys(ranges) as Numeric[]) {
    const { min, max, step } = ranges[name];
    settings[name] = clamp(Math.round(settings[name] / step) * step, min, max);
  }
  // A key is a string; anything else in a hand-edited file is no binding.
  settings.keys = Object.fromEntries(
    Object.entries(settings.keys).filter(([, key]) => typeof key === "string"),
  ) as Settings["keys"];
  return settings;
}

/** A theme's color, hex or Display P3; anything else in a hand-edited file is dropped. */
const color = (value: string | null | undefined) =>
  value && /^(#[0-9a-f]{3,8}|color\(display-p3( [\d.]+){3}( \/ [\d.]+)?\))$/i.test(value) ? value : undefined;

/**
 * A color with nothing seen through it, over the one behind it if there is one. Some themes are made
 * for windows that show the desktop, and here it would be the code that shows, through an open menu.
 */
function opaque(value: string, behind = value): string {
  const hex = /^#(?:([0-9a-f]{3})([0-9a-f])|([0-9a-f]{6})([0-9a-f]{2}))$/i.exec(value);
  const wide = /^(color\(display-p3[^/]*?) *\/ *([\d.]+)\)$/i.exec(value);
  if (!hex && !wide) return value;
  const full = hex ? `#${hex[1] ?? hex[3]}` : `${wide![1]})`;
  const shown = hex ? parseInt(hex[2] ? hex[2].repeat(2) : hex[4]!, 16) / 255 : Number(wide![2]);
  return shown >= 1 || behind === value ? full : `color-mix(in srgb, ${full} ${shown * 100}%, ${behind})`;
}

/** Paints Yin's own chrome from a theme: its surfaces, text and change colors, mixed for the rest. */
function paint(root: HTMLElement, c: Theme["colors"], isDark: boolean) {
  const theme = { dark: isDark };
  const editor = opaque(color(c.editor) ?? (theme.dark ? "#0e0e10" : "#ffffff"));
  const chrome = opaque(color(c.chrome) ?? editor, editor);
  const text = color(c.text) ?? (theme.dark ? "#ececef" : "#18181b");
  const set = (name: string, value: string) => root.style.setProperty(name, value);
  set("--bg", editor);
  set("--panel", chrome);
  set("--fg", text);
  set("--muted", `color-mix(in srgb, ${text} 58%, ${chrome})`);
  set("--line", `color-mix(in srgb, ${text} 12%, ${chrome})`);
  set("--line-strong", `color-mix(in srgb, ${text} 20%, ${chrome})`);
  set("--hover", `color-mix(in srgb, ${text} 9%, ${chrome})`);
  set("--note", `color-mix(in srgb, ${text} 4%, ${chrome})`);
  set("--accent", text);
  set("--accent-fg", chrome);
  set("--add", color(c.add) ?? (theme.dark ? "#4ade80" : "#16a34a"));
  set("--del", color(c.del) ?? (theme.dark ? "#f87171" : "#dc2626"));
  set("--info", color(c.accent) ?? "#3b9ee0");
  const own = (theme.dark ? defaultDark : defaultLight).colors;
  set("--change", color(c.change) ?? own.change);
  set("--working-copy", color(c.workingCopy) ?? own.workingCopy);
  set("--immutable", color(c.immutable) ?? own.immutable);
  // Not a theme's: the scheme chosen picks them, not the system's (styles.css has them for the
  // first paint alone).
  set("--mod", theme.dark ? "#38bdf8" : "#0284c7");
  set("--ren", theme.dark ? "#fbbf24" : "#b45309");
  set(
    "--shadow",
    theme.dark
      ? "0 8px 28px rgb(0 0 0 / 0.5), 0 1px 3px rgb(0 0 0 / 0.4)"
      : "0 8px 28px rgb(0 0 0 / 0.12), 0 1px 3px rgb(0 0 0 / 0.08)",
  );
  root.style.colorScheme = theme.dark ? "dark" : "light";
}

// Percent of the change color mixed into a changed line, and the alpha of a
// changed word's highlight, per contrast level.
const tints = {
  dark: { low: [12, 0.16], medium: [18, 0.24], high: [28, 0.34] },
  light: { low: [7, 0.12], medium: [11, 0.18], high: [18, 0.26] },
} as const;

/**
 * Sets how strongly changes are tinted. The diff's own CSS (diff.ts) reads the
 * mix variables, which inherit into its shadow roots; a changed word's
 * highlight is a final color, so Pierre's override is set directly.
 */
function tint(root: HTMLElement, contrast: Settings["contrast"], isDark: boolean) {
  const set = (name: string, value: string) => root.style.setProperty(name, value);
  for (const mode of ["dark", "light"] as const) {
    set(`--yin-line-${mode}`, `${100 - tints[mode][contrast][0]}%`);
  }
  const word = tints[isDark ? "dark" : "light"][contrast][1];
  for (const [kind, color] of [
    ["addition", "var(--add)"],
    ["deletion", "var(--del)"],
  ] as const)
    set(
      `--diffs-bg-${kind}-emphasis-override`,
      `color-mix(in srgb, ${color} ${Math.round(word * 100)}%, transparent)`,
    );
}

export const displayKey = (key: string) => {
  if (!key) return "";
  try {
    return formatForDisplay(key as Hotkey);
  } catch {
    return key;
  }
};

function createSettings() {
  const [settings, setSettings] = createStore<Settings>(sanitize(window.__YIN_SETTINGS__));
  const media = matchMedia("(prefers-color-scheme: dark)");
  const [systemDark, setSystemDark] = createSignal(media.matches);
  media.addEventListener("change", (event) => setSystemDark(event.matches));

  const dark = createMemo(() =>
    settings.colorScheme === "system" ? systemDark() : settings.colorScheme === "dark",
  );
  const colors = createMemo(() => (dark() ? settings.darkColors : settings.lightColors));

  createEffect(
    () => ({ ...settings, colors: colors(), isDark: dark() }),
    (current) => {
      const root = document.documentElement;
      paint(root, current.colors, current.isDark);
      tint(root, current.contrast, current.isDark);
      const set = (name: string, value: string) => root.style.setProperty(name, value);
      set("--font", current.uiFont);
      set("--mono", current.codeFont);
      set("--text", `${current.textSize}px`);
      set("--text-meta", `${current.textSize - 1}px`);
      set("--diffs-font-size", `${current.codeSize}px`);
      set("--diffs-line-height", `${current.lineHeight}px`);
      set("--ui-weight", String(current.uiWeight));
      set("--code-weight", String(current.codeWeight));
      set("--diffs-font-features", current.ligatures ? "normal" : '"liga" 0, "calt" 0');
    },
  );

  // Saved a moment after the last change (saver.ts), or at once when the page goes: Finish closes
  // the tab right away, and a request that outlives the page must say so (keepalive).
  // Each sends the settings as they are when it goes, so the last to land is the newest.
  // Numbered, so Yin keeps the newest of this page's saves whichever lands last: the one sent as
  // the page goes does not wait for those on their way.
  let saves = 0;
  const put = (keepalive: boolean): Promise<void> =>
    fetch(`/api/settings?${new URLSearchParams({ page, save: String(++saves) })}`, {
      method: "PUT",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(snapshot(settings)),
      keepalive,
    }).then(
      () => undefined,
      () => {
        // Kept on the page for this review; the next one starts from what was saved.
      },
    );
  const saver = createSaver(put, 300);
  // A tab closed with a change no request carried sends it, in one that outlives the page.
  addEventListener("pagehide", saver.leave);
  /** Sends a change still waiting, now, and waits for every save on its way: before the review
   * ends, the server with it. */
  const flushSaves = saver.flush;

  function update(patch: Partial<Settings>) {
    setSettings((s) => {
      Object.assign(s, patch);
    });
    saver.changed();
  }

  /** The action's key, or an empty string when it has none. */
  const keyFor = (action: Action): string => settings.keys[action] ?? definitionOf(action).key ?? "";
  /** The action's key as this platform writes it. */
  const keyText = (action: Action) => displayKey(keyFor(action));
  /** A button's tooltip with the action's current shortcut, as in "Refresh (⌘R)". */
  const hint = (text: string, action: Action) => (keyText(action) ? `${text} (${keyText(action)})` : text);

  const step = (name: Numeric, direction: 1 | -1) => {
    const { min, max, step: by } = ranges[name];
    update({ [name]: clamp(settings[name] + direction * by, min, max) });
  };

  function bind(action: Action, key: string | undefined) {
    const keys = { ...snapshot(settings).keys };
    if (key === undefined || key === (definitionOf(action).key ?? "")) delete keys[action];
    else keys[action] = key;
    update({ keys });
  }

  /** Picks a theme for one mode, keeping its colors for the next first paint. */
  const chooseTheme = (theme: Theme) =>
    update(
      theme.dark
        ? { darkTheme: theme.id, darkColors: theme.colors }
        : { lightTheme: theme.id, lightColors: theme.colors },
    );

  return {
    settings,
    update,
    flushSaves,
    /** Every setting back to its default; returns what takes it back. */
    reset() {
      const before = snapshot(settings);
      update(structuredClone(defaults));
      return () => update(structuredClone(before));
    },
    dark,
    keyFor,
    keyText,
    hint,
    step,
    bind,
    chooseTheme,
  };
}

export const preferences = createRoot(createSettings);

/** Every setting back to its default, as the reader asked, with a moment to take it back. */
export function restoreDefaults() {
  const undo = preferences.reset();
  toast.info("Settings restored to their defaults.", {
    id: "restored",
    action: { label: "Undo", onAction: undo },
  });
}

// Settings saved before themes carried their colors, or all of them, or naming a theme
// that is gone, are repaired from the catalog; it loads only in that case.
{
  const saved = window.__YIN_SETTINGS__ ?? {};
  const s = preferences.settings;
  const stale =
    (s.lightTheme !== defaults.lightTheme && !saved.lightColors) ||
    (s.darkTheme !== defaults.darkTheme && !saved.darkColors) ||
    !s.lightColors.change ||
    !s.darkColors.change;
  if (stale)
    void import("./themes.gen.ts").then(({ themes }) => {
      const find = (id: string) => themes.find((theme) => theme.id === id);
      const light = find(s.lightTheme) ?? defaultLight;
      const dark = find(s.darkTheme) ?? defaultDark;
      preferences.update({
        lightTheme: light.id,
        // What was saved stands, where it is this theme's: the file may have been edited by hand.
        lightColors: {
          ...light.colors,
          ...(light.id === s.lightTheme && saved.lightColors ? s.lightColors : {}),
        },
        darkTheme: dark.id,
        darkColors: { ...dark.colors, ...(dark.id === s.darkTheme && saved.darkColors ? s.darkColors : {}) },
      });
    });
}
