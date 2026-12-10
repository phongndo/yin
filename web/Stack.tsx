//! Jujutsu's stack, under the files: the line of changes under review, to go through one at a time,
//! several together, or whole, and what the one on screen says of itself. It comes with the review,
//! so this is the stack as it was when the diff was read. Git has none: a commit there is not
//! amended as it is reviewed, so the scope picker's graph is enough to find one.
//!
//! It is moored to the bottom, so the files stay where they are as it opens and closes, and what a
//! change says goes over the list, whose rows then stay under the pointer from one to the next.

import { toast } from "@ui-sdk/solid/toast";
import { createEffect, createMemo, createSignal, For, onSettled, Show, untrack } from "solid-js";
import type { Change, Stack } from "../src/protocol.ts";
import { copyText } from "./feedback.ts";
import { ChangeId, Gutter, gutterWidth, markOf, rowHeight, Tags } from "./Graph.tsx";
import { Icon } from "./Icon.tsx";
import { defaults, preferences } from "./settings.ts";
import { Splitter } from "./splitter.ts";
import {
  allOf,
  bodyOf,
  countOf,
  hasSteps,
  isWhole,
  lanesOf,
  listedOf,
  oneUnderReview,
  reviewedStack,
  runBetween,
  runScope,
  scopeIn,
  startOf,
  stackSummary,
  titleOf,
  underReview,
  unreadable,
  wholeOf,
  type Lanes,
  type Node,
} from "./stack.ts";
import { state } from "./state.ts";
import { sweepable, type Sweep } from "./sweep.ts";
import {
  keepsOwnView,
  lastPicked,
  ownStackHeight,
  ownStackOpen,
  setLastPicked,
  setOwnStackHeight,
  setOwnStackOpen,
  setScopeOpen,
  setScopeTab,
} from "./ui.ts";

const ROW = 26;
/** Under the last row, as in the styles. */
const END = 8;
/** The least the list is dragged to, and the most it takes until it is: less in a short window. */
const LEAST = 84;
const USUAL = { most: 256, ofWindow: 0.32 };
/** The most of the sidebar the panel takes, so the files always show; as in the styles. */
const OF_SIDEBAR = 0.7;
/** Folded away: it stays so from one review to the next. */
const folded = () => !(keepsOwnView() ? ownStackOpen() : preferences.settings.stackOpen);
const toggleFolded = () => {
  const open = folded();
  if (keepsOwnView()) setOwnStackOpen(open);
  else preferences.update({ stackOpen: open });
};

export function StackPanel() {
  const stack = () => {
    const review = state.review();
    // Beside a pull request, the changes here would be taken for its own.
    return review?.vcs === "jj" && review.stack && review.scope.kind !== "pr" && hasSteps(review.stack)
      ? review.stack
      : undefined;
  };
  return <Show when={stack()}>{(stack) => <StackList stack={stack()} />}</Show>;
}

/**
 * How tall the list is: as its rows, up to a height that can be dragged. It never takes more than
 * its rows fill, so a height for a long stack leaves no gap under a short one.
 */
function createListHeight(rows: () => number) {
  const [viewport, setViewport] = createSignal(innerHeight);
  const [room, setRoom] = createSignal(Number.POSITIVE_INFINITY);
  // A drag is followed at once, and kept when it is let go.
  const [dragged, setDragged] = createSignal<number>();
  const most = () => Math.max(LEAST, Math.min(rows() * rowHeight(ROW) + END, room()));
  const fit = (height: number) => Math.max(LEAST, Math.min(height, most()));
  const usual = () => Math.min(USUAL.most, Math.floor(viewport() * USUAL.ofWindow));
  const kept = () => (keepsOwnView() ? ownStackHeight() : preferences.settings.stackHeight);
  const settled = () => (kept() > 0 ? kept() : usual());
  const keep = (height: number) => {
    setDragged(undefined);
    if (keepsOwnView()) setOwnStackHeight(height);
    else preferences.update({ stackHeight: height });
  };
  return {
    /** What it may take, which the styles fit to its rows and its room, and what it then has. */
    asked: () => dragged() ?? settled(),
    height: () => fit(dragged() ?? settled()),
    most,
    canResize: () => rows() * rowHeight(ROW) + END > LEAST,
    // Back where it was, as when a drag is called off, nothing is dragged.
    drag: (height: number) => setDragged(height === fit(settled()) ? undefined : height),
    // At its usual height it goes on being that, whatever stack is next.
    keep: (height: number) => keep(height === fit(usual()) ? defaults.stackHeight : height),
    reset: () => keep(defaults.stackHeight),
    /** Reads the room there is: the sidebar's, without what is over the list in the panel. */
    measure(panel: HTMLElement, list: HTMLElement) {
      const over = list.getBoundingClientRect().top - panel.getBoundingClientRect().top;
      setViewport(innerHeight);
      setRoom(Math.floor(panel.parentElement!.clientHeight * OF_SIDEBAR - over));
    },
  };
}

function StackList(props: { stack: Stack }) {
  const scope = () => scopeIn(props.stack, state.review()?.scope);
  const changes = createMemo(() => listedOf(props.stack, scope()));
  const current = createMemo(() => underReview(allOf(props.stack), scope()));
  // The whole of another line is a run too, but is marked as the whole, like the working copy's.
  const isCurrent = (change: Change) =>
    !isWhole(props.stack, scope()) && current().some((one) => one.sha === change.sha);
  /** The one change under review, to say what it is of. */
  const only = () => oneUnderReview(allOf(props.stack), scope());
  const whole = createMemo(() => wholeOf(props.stack));
  /** Made on the working copy, when an earlier change is being edited: no part of the whole. */
  const reviewed = createMemo(() => new Set(reviewedStack(props.stack).map((change) => change.sha)));
  const isAhead = (change: Change) => whole()?.kind === "all" && !reviewed().has(change.sha);
  /** How many there are, and of how many, while some are under review together. */
  const count = () => {
    const held = changes().filter((change) => reviewed().has(change.sha));
    const all = (held.length ? held : changes()).length;
    const some = !isWhole(props.stack, scope()) && current().length > 1;
    return `${some ? `${current().length} of ` : ""}${all}${props.stack.more ? "+" : ""}`;
  };
  /** What the stack is made on, drawn as its last row: a commit of the base's own. */
  const below = createMemo((): Node | undefined => {
    if (!props.stack.base || props.stack.more) return undefined;
    const listed = new Set(changes().map((change) => change.sha));
    const sha =
      changes()
        .at(-1)
        ?.parents.find((parent) => !listed.has(parent)) ?? "base";
    return { id: sha, sha, parents: [] };
  });
  const graph = createMemo(() => lanesOf(below() ? [...changes(), below()!] : changes()));

  const size = createListHeight(
    () => changes().length + [whole(), props.stack.more, below()].filter(Boolean).length,
  );
  // What a change says over the list makes the panel taller, or once it is full, the list shorter.
  let panel: HTMLElement | undefined;
  /** How tall the list last was. */
  let seen = 0;
  const sizes = new ResizeObserver((entries) => {
    for (const { target } of entries) if (!target.isConnected) sizes.unobserve(target);
    if (!panel || !list?.isConnected) return;
    size.measure(panel, list);
    seen = list.getBoundingClientRect().height;
  });
  onSettled(() => {
    sizes.observe(panel!.parentElement!);
    sizes.observe(panel!);
    return () => sizes.disconnect();
  });

  // What is gone to is brought in sight, as stepping through a long stack does; a run stays where
  // it was let go, as long as any of it shows. Not when the same is read again: the list may have
  // been scrolled since.
  let list: HTMLUListElement | undefined;
  const key = createMemo(() => state.review()?.scopeKey);
  createEffect(key, () => {
    // Its end is where it was: what the description took from its top, or gave back, is scrolled
    // by, so no row moves.
    if (list && seen) list.scrollTop += seen - list.getBoundingClientRect().height;
    const shas = untrack(current).map((change) => change.sha);
    const rows = [...(list?.querySelectorAll<HTMLElement>("[data-change]") ?? [])].filter((row) =>
      shas.includes(row.dataset["change"]!),
    );
    const { top, bottom } = list?.getBoundingClientRect() ?? new DOMRect();
    const shows = (row: Element) => {
      const box = row.getBoundingClientRect();
      return box.bottom > top && box.top < bottom;
    };
    if (rows.length > 1 && rows.some(shows)) return;
    (rows[0] ?? list?.firstElementChild)?.scrollIntoView?.({ block: "nearest" });
  });

  const review = (run: readonly Change[]) =>
    void state.load(runScope(run.at(-1)!, run[0]!, props.stack.base));
  /** Shift takes every change from the one picked last without it to this one. */
  function pick(change: Change, extend: boolean) {
    const start = extend ? startOf(changes(), scope(), lastPicked()) : undefined;
    const run = start ? runBetween(changes(), start, change.sha) : [];
    if (!run.length) setLastPicked(change.sha);
    review(run.length ? run : [change]);
  }

  /** A run being chosen by sweeping over it, from the change it began at to the one it has come to. */
  const [swept, setSwept] = createSignal<{ from: string; to: string }>();
  const choosing = createMemo(() => {
    const ends = swept();
    return ends ? runBetween(changes(), ends.from, ends.to) : [];
  });
  const sweep: Sweep = {
    rows: "[data-change]",
    over(first, last) {
      const [from, to] = [first, last].map((row) => row.dataset["change"]!);
      const readable = [from, to].every((sha) => {
        const change = changes().find((one) => one.sha === sha);
        return change && !unreadable(change, changes());
      });
      if (readable) setSwept({ from: from!, to: to! });
    },
    done(taken) {
      const run = choosing();
      const from = swept()?.from;
      setSwept(undefined);
      if (!taken || !run.length) return;
      setLastPicked(from!);
      review(run);
    },
  };
  const row = (change: () => Change, lanes: () => Lanes | undefined) => {
    const why = () => unreadable(change(), changes());
    return (
      <li data-change={change().sha}>
        <button
          class={{
            "stack-row": true,
            untitled: !change().description,
            ahead: isAhead(change()),
            ranged: choosing().includes(change()),
          }}
          aria-current={isCurrent(change()) ? "true" : undefined}
          disabled={why() !== undefined}
          title={
            why() ??
            [
              titleOf(change()),
              `${change().author}, ${change().when}`,
              ...(isAhead(change()) ? ["Made on the working copy, so not in “All changes”"] : []),
              ...(changes().length > 1 ? ["Drag or Shift-click for several"] : []),
            ].join("\n")
          }
          onClick={(event) => pick(change(), event.shiftKey)}
        >
          <Gutter mark={markOf(change())} height={rowHeight(ROW)} lanes={lanes()} width={graph().width} />
          <span class="stack-title">{titleOf(change())}</span>
          <Show when={change().bookmarks.length}>
            <span class="stack-mark" title={change().bookmarks.join(", ")}>
              <Icon name="bookmarkFill" />
            </span>
          </Show>
          <ChangeId short={change().short} unique={change().unique} letters={4} />
        </button>
      </li>
    );
  };

  return (
    <>
      <Show when={!folded() && size.canResize()}>
        <Splitter
          class="stack-resizer"
          aria-label="Resize the stack"
          aria-controls="stack-rows"
          title="Drag to resize · double-click to reset"
          side="bottom"
          min={LEAST}
          max={size.most()}
          value={size.height()}
          onValueChange={size.drag}
          onValueCommit={size.keep}
          onDblClick={size.reset}
        />
      </Show>
      <section
        class={{ stack: true, folded: folded() }}
        aria-label="Stack"
        ref={(element) => (panel = element)}
      >
        <button
          class={{ "kind-head": true, closed: folded() }}
          aria-expanded={folded() ? "false" : "true"}
          onClick={toggleFolded}
        >
          <Icon name="chevronSm" />
          <span class="kind-name">{props.stack.base ? "Stack" : "Recent changes"}</span>
          <span class="kind-count">{count()}</span>
        </button>
        <Show when={!folded()}>
          <Show when={only()}>{(change) => <ChangeCard change={change()} stack={props.stack} />}</Show>
          <ul
            class={{ "stack-rows": true, choosing: choosing().length > 0 }}
            id="stack-rows"
            style={{ "max-height": `${size.asked()}px` }}
            ref={(element) => {
              list = element;
              sizes.observe(element);
              sweepable(element, sweep);
            }}
          >
            <Show when={whole()}>
              {(scopeOfAll) => (
                <li>
                  <button
                    class="stack-row"
                    aria-current={isWhole(props.stack, scope()) ? "true" : undefined}
                    title={
                      scopeOfAll().kind === "all"
                        ? preferences.hint(
                            `The whole stack: ${stackSummary(props.stack, "change")}`,
                            "reviewBranch",
                          )
                        : `${countOf(changes(), "change")} since ${props.stack.base}`
                    }
                    onClick={() => void state.load(scopeOfAll())}
                  >
                    <span class="stack-whole" style={{ width: `${gutterWidth(graph().width)}px` }}>
                      <Icon name="layers" />
                    </span>
                    <span class="stack-title">All changes</span>
                  </button>
                </li>
              )}
            </Show>
            <For each={changes()} keyed={(change) => change.sha}>
              {(change, at) => row(change, () => graph().rows[at()])}
            </For>
            <Show when={props.stack.more}>
              <li>
                <button
                  class="stack-row stack-base"
                  title="Find any change, however old"
                  onClick={() => {
                    setScopeTab("commits");
                    setScopeOpen(true);
                  }}
                >
                  <span class="stack-whole" style={{ width: `${gutterWidth(graph().width)}px` }}>
                    <Icon name="search" />
                  </span>
                  <span class="stack-title">Older changes</span>
                </button>
              </li>
            </Show>
            <Show when={below()}>
              <li>
                <button
                  class="stack-row stack-base"
                  title={`Compared with ${props.stack.base} · choose another`}
                  onClick={() => {
                    setScopeTab("views");
                    setScopeOpen(true);
                  }}
                >
                  <Gutter
                    mark="immutable"
                    height={rowHeight(ROW)}
                    lanes={graph().rows.at(-1)}
                    width={graph().width}
                  />
                  <span class="stack-title">{props.stack.base}</span>
                </button>
              </li>
            </Show>
          </ul>
        </Show>
      </section>
    </>
  );
}

/**
 * What a change says of itself: its whole description, who made it and when. One the stack has not
 * is only here, with why.
 */
function ChangeCard(props: { change: Change; stack: Stack }) {
  const apart = () => {
    const { apart, base, more } = props.stack;
    if (props.change !== apart || !base) return undefined;
    if (apart.immutable) return `already in ${base}`;
    // Where not all of the stack is listed, it may be of the rest.
    return more ? undefined : "not in this stack";
  };
  async function copy() {
    if (await copyText(props.change.short)) toast.success("Change id copied.", { id: "hint" });
    else toast.error("The browser did not allow copying.", { id: "hint" });
  }
  return (
    <div class="change-card">
      <div class="change-card-head">
        <button class="change-copy" title="Copy the change id" onClick={() => void copy()}>
          <ChangeId short={props.change.short} unique={props.change.unique} />
        </button>
        <Tags change={props.change} />
        <Show when={apart()}>{(why) => <span class="change-tag">{why()}</span>}</Show>
      </div>
      <p class={{ "change-title": true, untitled: !props.change.description }}>{titleOf(props.change)}</p>
      <Show when={bodyOf(props.change)}>{(body) => <p class="change-body">{body()}</p>}</Show>
      <p class="change-by">
        {props.change.author}
        <span title={`Commit ${props.change.sha}`}>{props.change.when}</span>
      </p>
    </div>
  );
}
