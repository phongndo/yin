//! The rows of the command palette and the scope picker: one list under a search field, in
//! labeled sections, each row an icon, its label with the letters the search matched, a detail and
//! its keys. Each list adds parts of its own to a row; what both show is drawn here.
//!
//! A history has no end, so a list can draw only the rows near what is in view (`RowWindow`): every
//! row is as tall as the next, and its place is known without drawing those before it.

import type { JSX } from "@solidjs/web";
import { CommandGroup, CommandGroupLabel, CommandItem, type CommandController } from "@ui-sdk/solid/command";
import { createEffect, createMemo, For, Show, untrack } from "solid-js";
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
  /** Listed, but not to be chosen: its title says why. */
  disabled?: boolean;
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

/** What of a list is in view, for one that draws only that. */
export interface RowWindow {
  /** How tall each row is. */
  row: number;
  /** How far the list is scrolled, and how much of it shows. */
  top: number;
  height: number;
  /**
   * Rows drawn wherever they are: the highlighted one, which the field names as its own and the
   * Command scrolls to once it is there, and one a finger began to slide from.
   */
  kept: readonly string[];
}

/** Rows drawn past each edge, so a fast scroll shows no gap, and the window moves by this many. */
const SPARE = 12;
/** About how tall a section's label is, which the spare rows more than cover. */
const LABEL = 28;

/** Where a section's rows are: how many are listed before them, and how far down they start. */
interface Place {
  before: number;
  top: number;
}

/** Which of a section's rows to draw: those near the view, and those kept. */
export function inWindow(rows: readonly ListRow[], { top }: Place, view: RowWindow): number[] {
  // In whole steps, so most of a scroll draws nothing new.
  const step = (at: number) => Math.floor((at - top) / view.row / SPARE) * SPARE;
  const first = Math.max(0, step(view.top) - SPARE);
  const last = Math.min(rows.length, step(view.top + view.height) + 2 * SPARE);
  const drawn = Array.from({ length: Math.max(0, last - first) }, (_, at) => first + at);
  const kept = [...new Set(view.kept)].map((id) => rows.findIndex((row) => row.id === id));
  const apart = kept.filter((at) => at >= 0 && (at < first || at >= last));
  return apart.length ? [...drawn, ...apart].sort((a, b) => a - b) : drawn;
}

/** A list's sections and their rows. */
export function Sections<R extends ListRow>(props: {
  sections: readonly Section<R>[];
  /** Draws only what is in view; the Command must then be given every row as `items`. */
  window?: RowWindow;
  /** What choosing a row does, unless the Command says it for all of them (`onAction`). */
  onSelect?: (row: R, event: Event) => void;
  /** The row's icon, when not its own `icon`. */
  icon?: (row: R) => JSX.Element;
  /** Said of the icon on hover: what kind of row it is. */
  iconTitle?: (row: R) => string | undefined;
  /** Shown before the label. */
  lead?: (row: R) => JSX.Element;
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
  const places = createMemo(() => {
    let [before, top] = [0, 0];
    return props.sections.map(({ label, rows }): Place => {
      const place = { before, top: top + (label ? LABEL : 0) };
      before += rows.length;
      top = place.top + rows.length * (props.window?.row ?? 0);
      return place;
    });
  });
  /** A section's rows to draw, each with its place in it. */
  const drawn = (rows: readonly R[], section: number) =>
    (props.window ? inWindow(rows, places()[section]!, props.window) : [...rows.keys()]).map((at) => ({
      id: rows[at]!.id,
      at,
    }));
  const one = (section: () => Section<R>, place: () => number, at: () => number) => {
    // A row on its way out may be asked once more, when another is at its place, or none.
    const row = createMemo<R>((last) => {
      const next = section().rows[at()];
      return last && next?.id !== last.id ? last : next!;
    });
    const held = () =>
      props.window && { top: `${at() * props.window.row}px`, height: `${props.window.row}px` };
    return (
      <CommandItem
        class={{ "menu-item": true, "palette-item": true, ...props.classes?.(row()) }}
        style={held()}
        data-row={row().id}
        aria-posinset={props.window && places()[place()]!.before + at() + 1}
        aria-setsize={props.window && places().at(-1)!.before + props.sections.at(-1)!.rows.length}
        value={row().id}
        label={row().label}
        disabled={row().disabled}
        title={props.title?.(row())}
        aria-current={props.check === "column" && row().checked ? "true" : undefined}
        onSelect={(event) => props.onSelect?.(row(), event)}
      >
        <span class="palette-icon" title={props.iconTitle?.(row())} aria-hidden="true">
          {props.icon?.(row()) ?? <Icon name={row().icon} />}
        </span>
        {props.lead?.(row())}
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
    );
  };
  return (
    <For each={props.sections} keyed={(section) => section.label}>
      {(section, place) => (
        <CommandGroup class="palette-group">
          <Show when={section().label}>
            <CommandGroupLabel class="menu-label">{section().label}</CommandGroupLabel>
          </Show>
          <div
            class={{ windowed: props.window !== undefined }}
            style={props.window && { height: `${section().rows.length * props.window.row}px` }}
          >
            <For each={drawn(section().rows, place())} keyed={(row) => row.id}>
              {(row) => one(section, place, () => row().at)}
            </For>
          </div>
        </CommandGroup>
      )}
    </For>
  );
}
