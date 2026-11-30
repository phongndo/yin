//! The rows of the command palette and the scope picker: one list under a search field, in
//! labeled sections, each row an icon, its label with the letters the search matched, a detail and
//! its keys. Each list adds parts of its own to a row; what both show is drawn here.

import type { JSX } from "@solidjs/web";
import { CommandGroup, CommandGroupLabel, CommandItem, type CommandController } from "@ui-sdk/solid/command";
import { createEffect, For, Show, untrack } from "solid-js";
import { Icon } from "./Icon.tsx";
import type { IconName } from "./icons.gen.ts";
import { Marked } from "./Marked.tsx";
import { search, type Searchable } from "./search.ts";
import { keyHint } from "./ui.ts";

export interface ListRow extends Searchable {
  id: string;
  icon: IconName;
  detail?: string;
  keys?: string;
  checked?: boolean;
  /** Which characters of the label the search matched. */
  marks?: ReadonlySet<number>;
}

export interface Section<R> {
  label: string;
  rows: readonly R[];
}

/** The best matches for `text`, at most `limit`, each marked where it matched: only those are copied. */
export function rank<R extends ListRow>(rows: readonly R[], text: string, limit = 100): R[] {
  return search(rows, text)
    .slice(0, limit)
    .map(({ entry, marks }) => ({ ...entry, marks }));
}

/**
 * Highlights the row `first` names each time `when` changes, as a search is answered: only then,
 * so a row the reader moved to stays highlighted while the list changes under it. `first` is read
 * once the change has gone through, never mid-way, when the list may still be the last search's.
 * A row the list has not taken in yet can't be highlighted, so it is tried again for a moment,
 * unless a newer search came meanwhile. `also` hears of it, since the controller does not report
 * its own highlight.
 */
export function highlightFirst(
  command: CommandController,
  when: () => unknown,
  first: () => string | undefined,
  also?: (id: string) => void,
) {
  let turn = 0;
  const highlight = (id: string, mine: number, tries: number) => {
    if (mine !== turn) return;
    // Already highlighted counts: the controller says no to a value it has.
    if (command.setValue(id) || command.getValue() === id) also?.(id);
    else if (tries > 0) setTimeout(() => highlight(id, mine, tries - 1));
  };
  createEffect(when, () => {
    const mine = ++turn;
    queueMicrotask(() => {
      const id = untrack(first);
      if (id) highlight(id, mine, 10);
    });
  });
}

/** A list's sections and their rows. */
export function Sections<R extends ListRow>(props: {
  sections: readonly Section<R>[];
  onSelect: (row: R, event: Event) => void;
  /** The row's icon, when not its own `icon`. */
  icon?: (row: R) => JSX.Element;
  /** Said of the icon on hover: what kind of row it is. */
  iconTitle?: (row: R) => string | undefined;
  /** Shown between the detail and the check. */
  extra?: (row: R) => JSX.Element;
  title?: (row: R) => string | undefined;
  classes?: (row: R) => Record<string, boolean>;
  /**
   * Where the check goes. "column": at the row's end on every row, so details line up and the
   * checked row is the current one; "inline": before the keys, on a checked row alone.
   */
  check: "column" | "inline";
}) {
  return (
    <For each={props.sections} keyed={(section) => section.label}>
      {(section) => (
        <CommandGroup class="palette-group">
          <Show when={section().label}>
            <CommandGroupLabel class="menu-label">{section().label}</CommandGroupLabel>
          </Show>
          <For each={section().rows} keyed={(row) => row.id}>
            {(row) => (
              <CommandItem
                class={{ "menu-item": true, "palette-item": true, ...props.classes?.(row()) }}
                value={row().id}
                label={row().label}
                title={props.title?.(row())}
                aria-current={props.check === "column" && row().checked ? "true" : undefined}
                onSelect={(event) => props.onSelect(row(), event)}
              >
                <span class="palette-icon" title={props.iconTitle?.(row())} aria-hidden="true">
                  {props.icon?.(row()) ?? <Icon name={row().icon} />}
                </span>
                <Marked label={row().label} marks={row().marks} />
                <Show when={row().detail}>
                  <span class="palette-detail">{row().detail}</span>
                </Show>
                {props.extra?.(row())}
                <Show when={props.check === "inline" && row().checked}>
                  <span class="menu-check">
                    <Icon name="check" />
                    <span class="sr-only">On</span>
                  </span>
                </Show>
                <Show when={keyHint(row().keys)}>{(keys) => <kbd class="palette-keys">{keys()}</kbd>}</Show>
                <Show when={props.check === "column"}>
                  <span class="menu-check">
                    <Show when={row().checked}>
                      <Icon name="check" />
                    </Show>
                  </span>
                </Show>
              </CommandItem>
            )}
          </For>
        </CommandGroup>
      )}
    </For>
  );
}
