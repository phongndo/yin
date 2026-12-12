//! Themes are registered with Pierre by name before anything asks for them. The default ones come
//! with the page; a community theme's file, and the list of them, load only when one is in use.

import { registerCustomTheme, resolveThemes } from "@pierre/diffs";
import { themes as builtIn } from "@pierre/highlights/themes/loader";
import dark from "@pierre/highlights/themes/pierre-dark";
import light from "@pierre/highlights/themes/pierre-light";

const bundled: Record<string, unknown> = { "pierre-dark": dark, "pierre-light": light };
const registered = new Set<string>();

/** Makes a chosen theme known to Pierre. */
export async function useTheme(id: string): Promise<void> {
  if (registered.has(id)) return;
  let load: unknown = id in bundled ? async () => ({ default: bundled[id] }) : builtIn[id];
  if (id.includes(":")) load = (await import("./themes.loaders.gen.ts")).communityThemes[id];
  if (!load || registered.has(id)) return;
  registered.add(id);
  registerCustomTheme(id, load as never, "zed");
}

/**
 * Makes the themes the page starts with known to Pierre. The highlighter workers start only once
 * their themes are resolved: the default ones are by then, so they start at once, ahead of the
 * review. Any other is not waited for, as the page would stay blank while its file loads.
 */
export async function startThemes(ids: string[]): Promise<void> {
  await Promise.all(ids.map(useTheme)).catch(() => {});
  if (ids.every((id) => id in bundled)) await resolveThemes(ids as never, "highlights").catch(() => {});
}

/** A theme's name as its group lists it: in the Base16 group, without the "Base16" each repeats. */
export const themeName = (theme: { name: string; group: string }) =>
  theme.group === "base16" ? theme.name.replace(/^Base16\s+/i, "") : theme.name;
