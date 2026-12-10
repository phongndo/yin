//! How a change or a commit is drawn wherever one is listed: its part of the graph, its id with
//! the letters that name it set apart, and what is marked on it.

import { For, Show } from "solid-js";
import type { Change } from "../src/protocol.ts";
import { Icon } from "./Icon.tsx";
import { isUncommitted, type Lanes } from "./stack.ts";
import { terms, touchOnly } from "./ui.ts";
import { capitalize } from "./words.ts";

/** How far apart lanes are: less where there are many, so the text keeps its room, and its place. */
const stepOf = (width: number) => (width > 6 ? Math.max(5, 60 / (width - 1)) : 12);
const inset = 8;
const bend = 8;

/** Lanes past the first, where a line is not told by its place alone, have these colors in turn. */
const COLORS = 5;
const colorOf = (lane: number) => (lane ? `lane lane-${((lane - 1) % COLORS) + 1}` : "lane");

export type Mark = "workingCopy" | "uncommitted" | "head" | "conflict" | "immutable" | "change";
export const markOf = (change: Change): Mark =>
  isUncommitted(change)
    ? "uncommitted"
    : change.workingCopy
      ? "workingCopy"
      : change.conflict
        ? "conflict"
        : change.immutable
          ? "immutable"
          : "change";
/** Half of what each mark takes, with air around it, which the lines stop short of. */
const room: Record<Mark, number> = {
  workingCopy: 9,
  uncommitted: 6.5,
  head: 6.5,
  conflict: 6,
  immutable: 6.5,
  change: 5.5,
};

/** How wide a graph of so many lanes is. */
export const gutterWidth = (width: number) => 2 * inset + (width - 1) * stepOf(width);

/** A row's part of the graph: its own mark and the lines through it. `height` is the row's, so
 * the lines of one row meet the next one's; without lanes there is only the mark. */
export function Gutter(props: { mark: Mark; height: number; lanes?: Lanes; width?: number }) {
  const step = () => stepOf(props.width ?? 1);
  const x = (lane: number) => inset + lane * step();
  const at = () => x(props.lanes?.at ?? 0);
  const size = () => gutterWidth(props.width ?? 1);
  const middle = () => props.height / 2;
  const line = ({ from, to }: { from: number; to: number }) => {
    if (from !== props.lanes?.at && from === to) return `M${x(from)} ${middle()}V${props.height}`;
    // Past this row, then over into the lane of its mark.
    if (from !== props.lanes?.at)
      return `M${x(from)} ${middle()}C${x(from)} ${props.height} ${x(to)} ${middle()} ${x(to)} ${props.height}`;
    if (from === to) return `M${x(to)} ${middle() + room[props.mark]}V${props.height}`;
    // Out of the side of its mark, then down into the other lane.
    const side = Math.sign(to - from);
    const turn = Math.min(bend, middle(), Math.abs(x(to) - x(from)) - room[props.mark] + 2);
    return `M${x(from) + side * room[props.mark]} ${middle()}H${x(to) - side * turn}a${turn} ${turn} 0 0 ${side > 0 ? 1 : 0} ${side * turn} ${turn}V${props.height}`;
  };
  return (
    <span class="gutter" style={{ width: `${size()}px`, height: `${props.height}px` }} aria-hidden="true">
      <svg width={size()} height={props.height} viewBox={`0 0 ${size()} ${props.height}`} fill="none">
        <For each={props.lanes?.above ?? []}>
          {(lane) => (
            <path
              class={colorOf(lane)}
              d={`M${x(lane)} 0V${lane === props.lanes?.at ? middle() - room[props.mark] : middle()}`}
            />
          )}
        </For>
        <For each={props.lanes?.below ?? []}>
          {(edge) => (
            // A line between two lanes is the outer one's: a branch's, leaving or coming back.
            <path class={colorOf(Math.max(edge.from, edge.to))} d={line(edge)} />
          )}
        </For>
        <Show when={props.lanes?.open}>
          <path
            class={`${colorOf(props.lanes!.at)} open`}
            d={`M${at()} ${middle() + room[props.mark]}V${props.height}`}
          />
        </Show>
        <Show when={props.mark === "change"}>
          <circle class={`mark ${colorOf(props.lanes?.at ?? 0)}`} cx={at()} cy={middle()} r="3.5" />
        </Show>
        <Show when={props.mark === "uncommitted"}>
          <circle class="mark uncommitted" cx={at()} cy={middle()} r="4.25" />
        </Show>
        <Show when={props.mark === "head"}>
          <circle class="mark head" cx={at()} cy={middle()} r="4.25" />
          <circle class="mark-dot" cx={at()} cy={middle()} r="1.75" />
        </Show>
        <Show when={props.mark === "immutable"}>
          <path class="mark solid" d={`M${at()} ${middle() - 4.5}l4.5 4.5l-4.5 4.5l-4.5 -4.5z`} />
        </Show>
        <Show when={props.mark === "conflict"}>
          <path class="mark conflict" d={`M${at() - 3.5} ${middle() - 3.5}l7 7m0 -7l-7 7`} />
        </Show>
      </svg>
      <Show when={props.mark === "workingCopy"}>
        <span class="mark-at" style={{ left: `${at()}px` }}>
          <Icon name="at" />
        </span>
      </Show>
    </span>
  );
}

/** A row's height, as the styles have it: a finger's on a touch screen. */
export const rowHeight = (mouse: number) => (touchOnly() ? 44 : mouse);

/** An id, the letters that are enough to name it set apart, as jj shows its own. */
export function ChangeId(props: { short: string; unique: number; letters?: number }) {
  const shown = () => props.short.slice(0, Math.max(props.letters ?? props.short.length, props.unique));
  return (
    <span class="change-id">
      <b>{shown().slice(0, props.unique)}</b>
      {shown().slice(props.unique)}
    </span>
  );
}

/** The most names shown on one change; the rest are counted. */
const NAMES = 2;

/**
 * What is marked on a change: its bookmarks or branches, its tags, and what is out of the
 * ordinary. That it is a merge is said only where no graph shows it.
 */
export function Tags(props: {
  change: Pick<Change, "bookmarks" | "parents" | "conflict" | "divergent" | "empty"> & {
    readonly tags?: readonly string[];
  };
  inGraph?: boolean;
}) {
  const names = () => [
    ...props.change.bookmarks.map((name) => ({ name, kind: terms().ref, icon: terms().refIcon })),
    ...(props.change.tags ?? []).map((name) => ({ name, kind: "tag", icon: "tag" }) as const),
  ];
  const rest = () => names().slice(NAMES);
  return (
    <>
      <For each={names().slice(0, NAMES)}>
        {({ name, kind, icon }) => (
          <span
            class={["change-tag", kind === "tag" ? "tagged" : "bookmark"]}
            title={`${capitalize(kind)} ${name}`}
          >
            <Icon name={icon} />
            <span class="tag-name">{name}</span>
          </span>
        )}
      </For>
      <Show when={rest().length}>
        <span
          class="change-tag"
          title={rest()
            .map(({ name, kind }) => `${capitalize(kind)} ${name}`)
            .join("\n")}
        >
          +{rest().length}
        </span>
      </Show>
      <Show when={props.change.conflict}>
        <span class="change-tag bad">conflict</span>
      </Show>
      <Show when={props.change.divergent}>
        <span class="change-tag bad" title="Several commits have this change id">
          divergent
        </span>
      </Show>
      <Show when={props.change.empty}>
        <span class="change-tag">empty</span>
      </Show>
      <Show when={props.change.parents.length > 1 && !props.inGraph}>
        <span class="change-tag" title="Compared with its first parent">
          merge
        </span>
      </Show>
    </>
  );
}
