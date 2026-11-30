//! What the filter menus offer, the same in the sidebar's and on the palette's
//! page: the kinds and Git statuses there are, and how choosing one changes what is hidden.

import { createEffect, createMemo, createRoot } from "solid-js";
import type { IconName } from "./icons.gen.ts";
import { kindOf, kindOfPath, kinds, state, statuses, statusOf, type Kind } from "./state.ts";

export const kindIcons: Record<Kind, IconName> = {
  code: "code",
  tests: "checkCircle",
  generated: "gear",
  docs: "fileText",
};

/**
 * The kinds and statuses there are to filter by: those of the change's files, and exploring, the
 * kinds of every file too. One alone is no choice, so it is not offered, unless it is hidden (it
 * must be shown again somehow) or, for a status, while exploring: hiding it leaves the files the
 * change leaves alone.
 */
export const filterOptions = createRoot(() =>
  createMemo(() => {
    const files = state.files();
    const catalog = state.catalog();
    const others = state.showUnchanged() && Array.isArray(catalog) ? catalog : [];
    const present = {
      kinds: kinds.filter(
        (kind) =>
          files.some((file) => kindOf(file) === kind) || others.some((path) => kindOfPath(path) === kind),
      ),
      statuses: statuses.filter((status) => files.some((file) => statusOf(file) === status)),
    };
    const offered = <T>(there: T[], hidden: ReadonlySet<T>, alone = false) =>
      there.length > 1 || alone || there.some((value) => hidden.has(value)) ? there : [];
    return {
      kinds: offered(present.kinds, state.hiddenKinds()),
      statuses: offered(present.statuses, state.hiddenStatuses(), state.showUnchanged()),
    };
  }),
);

/** What is hidden once `value` is chosen: it alone shown with `only`, else hidden or shown again. */
export function toggleHidden<T>(hidden: ReadonlySet<T>, all: readonly T[], value: T, only = false): Set<T> {
  if (only) return new Set(all.filter((other) => other !== value));
  const next = new Set(hidden);
  if (!next.delete(value)) next.add(value);
  return next;
}

/** Reads the files the review leaves alone, once, the first time `wanted` holds. */
export function readCatalogWhen(wanted: () => boolean) {
  createEffect(
    () => wanted() && state.store.review !== undefined && state.catalog() === undefined,
    (read) => {
      if (read) state.readCatalog();
    },
  );
}
