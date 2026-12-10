//! The stack a review is in, as the page shows it: the lanes of its graph, the run between two of
//! its changes, and which of them are under review. A change is Jujutsu's, or a commit of Git's.
//! Plain data, for Jujutsu's stack beside the files (Stack.tsx) and the graph in the scope picker.

import type { Change, Scope, Stack } from "../src/protocol.ts";

/** What a graph is made of: a commit, what a scope calls it, and those it was made on. */
export interface Node {
  readonly id: string;
  readonly sha: string;
  readonly parents: readonly string[];
  readonly workingCopy?: boolean;
}

/** A row of the graph, between the one above and the one below. */
export interface Lanes {
  /** The lane its own node is in. */
  readonly at: number;
  /** The lanes with a line from the row above. */
  readonly above: readonly number[];
  /** The lines to the row below, from their lane at this row to their lane at that. */
  readonly below: readonly { readonly from: number; readonly to: number }[];
  /** Its own line goes no further: it was made on something that is not listed, or too far off. */
  readonly open: boolean;
}

/** How many rows on a line may end to be one seen whole, about, as the list is scrolled. */
const NEAR = 40;

/**
 * The lanes of changes listed each before its parents. A lane is a parent some row above waits
 * for; a change whose parent is already waited for joins that lane at once, as in `jj log`, or
 * where that is further out, it joins the change's: the line all others leave from stays first.
 * While there is `more` to list, a parent not listed yet is still to come.
 *
 * With `most` lanes, half are for any line, the rest for those that end near, and the last for one
 * from a row to the next: any other that finds no room is cut short at its change, as one to a
 * parent that is not listed. So long lines never crowd out the short ones, which say more.
 */
export function lanesOf(
  nodes: readonly Node[],
  { most = Number.POSITIVE_INFINITY, more = false } = {},
): { rows: Lanes[]; width: number } {
  const places = new Map(nodes.map((node, at) => [node.sha, at]));
  const waited: (string | undefined)[] = [];
  const free = () => {
    const lane = waited.indexOf(undefined);
    return lane < 0 ? waited.length : lane;
  };
  let width = 1;
  const rows = nodes.map(({ sha, parents }, row): Lanes => {
    const above = waited.flatMap((id, lane) => (id === undefined ? [] : [lane]));
    const own = waited.indexOf(sha);
    const at = own < 0 ? free() : own;
    waited[at] = undefined;
    const below = above.filter((lane) => lane !== at).map((lane) => ({ from: lane, to: lane }));
    let cut = false;
    for (const parent of parents) {
      const place = places.get(parent);
      let to = waited.indexOf(parent);
      if (to < 0) {
        const comes = place === undefined ? more : place > row;
        const rows = (place ?? Number.POSITIVE_INFINITY) - row;
        const fits = (lane: number) =>
          lane < (rows === 1 ? most : rows <= NEAR ? most - 1 : Math.ceil(most / 2));
        to = waited[at] === undefined && fits(at) ? at : free();
        if (!comes || !fits(to)) {
          cut = true;
          continue;
        }
        waited[to] = parent;
      } else if (to > at && waited[at] === undefined) {
        const joining = below.findIndex(({ from }) => from === to);
        below[joining] = { from: to, to: at };
        waited[to] = undefined;
        waited[at] = parent;
        to = at;
      }
      below.push({ from: at, to });
    }
    width = Math.max(width, at + 1, waited.length);
    const open = cut && waited[at] === undefined;
    while (waited.length && waited.at(-1) === undefined) waited.pop();
    return { at, above, below, open };
  });
  return { rows, width };
}

/** Which of them `roots` reach: those, and all they were made on. */
export function reachedFrom(nodes: readonly Node[], roots: readonly string[]): Set<string> {
  const found = new Set(roots);
  for (const node of nodes) if (found.has(node.sha)) for (const parent of node.parents) found.add(parent);
  return found;
}

/** A node and all it was made on, among those listed each before its parents. */
const under = (nodes: readonly Node[], sha: string) => reachedFrom(nodes, [sha]);

/** All that a run from one change can end at: what it was made on, and what was made on it. */
export function lineOf(nodes: readonly Node[], sha: string): Set<string> {
  const above = new Set([sha]);
  for (const node of nodes.toReversed())
    if (node.parents.some((parent) => above.has(parent))) above.add(node.sha);
  return new Set([...under(nodes, sha), ...above]);
}

/**
 * The changes from one to another, both with them, newest first and the oldest named last,
 * whichever way round they are named; none when neither was made on the other. They are what the
 * diff of the run holds: all the newest was made on that the oldest's parent was not, so what a
 * merge between them brought in too, though no line through it ends at both.
 */
export function runBetween<N extends Node>(nodes: readonly N[], a: string, b: string): N[] {
  const oneWay = (older: string, newer: string) => {
    const within = under(nodes, newer);
    const oldest = nodes.find((node) => node.sha === older);
    if (!oldest || !within.has(older)) return [];
    // A merge on its own is the one change, whatever it brought in.
    if (older === newer) return [oldest];
    const before = reachedFrom(nodes, oldest.parents.slice(0, 1));
    const held = ({ sha }: N) => sha !== older && within.has(sha) && !before.has(sha);
    return [...nodes.filter(held), oldest];
  };
  if (![a, b].every((sha) => nodes.some((node) => node.sha === sha))) return [];
  const run = oneWay(a, b);
  return run.length ? run : oneWay(b, a);
}

/**
 * Whether a run is all its diff holds. What a merge in it brought may go on past what is listed, so
 * there may be more of it there.
 */
export function holdsAll(nodes: readonly Node[], run: readonly Node[]): boolean {
  if (run.length < 2) return true;
  const known = reachedFrom(nodes, run.at(-1)!.parents.slice(0, 1));
  for (const { sha } of run) known.add(sha);
  return run.every(({ parents }) => parents.every((parent) => known.has(parent)));
}

/**
 * The changes a scope is of, newest first; the whole stack is no run of them, and has none. A run
 * that starts before what is listed is the listed part of it.
 */
export function underReview<N extends Node>(nodes: readonly N[], scope: Scope | undefined): N[] {
  if (scope?.kind === "uncommitted") return nodes.filter((node) => node.workingCopy);
  if (scope?.kind !== "changes" && scope?.kind !== "commits") return [];
  const [from, to] = [scope.from, scope.to].map(
    (id) => nodes.find((node) => node.id === id || node.sha === id)?.sha,
  );
  if (!to) return [];
  if (from) return runBetween(nodes, from, to);
  const within = under(nodes, to);
  return nodes.filter((node) => within.has(node.sha));
}

/**
 * Where a run picked with Shift starts: of those under review, the one picked `last` without it,
 * else the oldest. None where that is older than what is listed.
 */
export function startOf(nodes: readonly Node[], scope: Scope | undefined, last?: string): string | undefined {
  const run = underReview(nodes, scope);
  if (run.some((node) => node.sha === last)) return last;
  const oldest = run.at(-1);
  const ends = scope && "from" in scope ? [scope.from, scope.to] : [oldest?.id];
  return oldest && [oldest.id, oldest.sha].some((id) => ends.includes(id)) ? oldest.sha : undefined;
}

/** The one change a scope is of, if it is of one. */
export const oneUnderReview = <N extends Node>(nodes: readonly N[], scope: Scope | undefined) =>
  scope?.kind === "uncommitted" ||
  ((scope?.kind === "changes" || scope?.kind === "commits") && scope.from === scope.to)
    ? underReview(nodes, scope)[0]
    : undefined;

/** What Git has not committed: it heads the stack as a change would, but has no id to show. */
export const isUncommitted = (change: Pick<Change, "workingCopy" | "short">): boolean =>
  change.workingCopy === true && !change.short;

/**
 * The changes a list shows: what is uncommitted only while anything is, or it is under review, or
 * with no base, when it is all there is to come back to.
 */
export const listedOf = (stack: Stack, scope: Scope | undefined): Change[] =>
  stack.changes.filter(
    (change) => !(isUncommitted(change) && change.empty) || !stack.base || scope?.kind === "uncommitted",
  );

/** What a stack takes a scope for: with no base to compare with, the whole is what is uncommitted. */
export const scopeIn = (stack: Stack, scope: Scope | undefined): Scope | undefined =>
  scope?.kind === "all" && !stack.base ? { kind: "uncommitted" } : scope;

/** Whether a stack is more than the work in hand: on its base there is nothing to go through. */
export const hasSteps = (stack: Stack): boolean =>
  stack.apart !== undefined ||
  stack.changes.some((change) => !change.workingCopy || change.description !== "");

/** What reviews the changes from one to another: the working copy alone is followed as it moves. */
export const runScope = (
  from: Pick<Node, "id" | "workingCopy">,
  to: Pick<Node, "id" | "workingCopy">,
  base?: string,
): Scope =>
  from.id === to.id && to.workingCopy
    ? { kind: "uncommitted", base }
    : { kind: "changes", from: from.id, to: to.id, base };

/** Why a change can't be shown, if it can't. What the working copy holds is on disk, conflicts and all. */
export function unreadable(change: Change, changes: readonly Change[]): string | undefined {
  if (change.conflict && !change.workingCopy) return "It has conflicts: resolve them to review it.";
  const parent = changes.find((other) => other.sha === change.parents[0]);
  return parent?.conflict ? "It is made on a change with conflicts: resolve them to review it." : undefined;
}

/** All a stack came with: its line, and what is under review apart from it. */
export const allOf = (stack: Stack | undefined): readonly Change[] =>
  stack ? [...stack.changes, ...(stack.apart ? [stack.apart] : [])] : [];

/** The changes of a stack its review holds: the working copy and what it was made on. */
export function reviewedStack(stack: Stack): Change[] {
  const at = stack.changes.find((change) => change.workingCopy);
  if (!at) return [];
  const within = under(stack.changes, at.sha);
  return stack.changes.filter((change) => within.has(change.sha));
}

/**
 * What reviews a stack whole: the working copy's with what is on disk, another line as the run it
 * is. None where that would be no more than one change, or less than all that are listed.
 */
export function wholeOf(stack: Stack): Scope | undefined {
  if (!stack.base) return undefined;
  if (stack.changes.some((change) => change.workingCopy)) return { kind: "all", base: stack.base };
  const [newest, oldest] = [stack.changes[0], stack.changes.at(-1)];
  if (!newest || !oldest || newest === oldest || stack.more) return undefined;
  const run = runBetween(stack.changes, oldest.sha, newest.sha);
  return run.length === stack.changes.length ? runScope(oldest, newest, stack.base) : undefined;
}

/** Whether a scope is the whole of a stack. */
export const isWhole = (stack: Stack, scope: Scope | undefined): boolean => {
  if (scope?.kind === "all") return true;
  const whole = wholeOf(stack);
  return (
    scope?.kind === "changes" &&
    whole?.kind === "changes" &&
    scope.from === whole.from &&
    scope.to === whole.to
  );
};

/**
 * The review one step up the stack (-1) or down it (1), as the stack lists them: all of it, then
 * its changes from the newest. None past either end; from elsewhere, the stack.
 */
export function stepStack(stack: Stack, from: Scope, direction: 1 | -1): Scope | undefined {
  const scope = scopeIn(stack, from);
  const onWhole = isWhole(stack, scope);
  const changes = listedOf(stack, scope);
  const run = onWhole ? [] : underReview(changes, scope);
  if (!run.length && !onWhole) return { kind: "all", base: stack.base };
  let at = changes.indexOf((direction < 0 ? run[0] : run.at(-1))!) + direction;
  while (changes[at] && unreadable(changes[at]!, changes)) at += direction;
  const next = changes[at];
  if (next) return runScope(next, next, stack.base);
  return at < 0 && !onWhole ? wholeOf(stack) : undefined;
}

/** The first line of a description, as a list shows it, or jj's words for none. */
export const titleOf = (change: Pick<Change, "description">) =>
  change.description.split("\n", 1)[0]!.trim() || "(no description set)";

/**
 * What a description says after its first line. Lines broken at a terminal's width are joined, for
 * a page as wide as it is; lists, trailers, indented text and short lines stay as they are.
 */
export function bodyOf(change: Pick<Change, "description">): string {
  const lines = change.description.split("\n").slice(1);
  const broken = (line: string, at: number) =>
    (lines[at - 1]?.length ?? 0) >= 48 && /^(?![-*+>#|]|\d+[.)]\s|[A-Z][\w-]*:\s)\S/.test(line);
  return lines
    .map((line, at) => (broken(line, at) ? " " : "\n") + line)
    .join("")
    .trim();
}

/** How many of `one` there are, in words: "3 changes". What is uncommitted is none. */
export function countOf(changes: readonly Change[], one: string): string {
  const count = changes.filter((change) => !isUncommitted(change)).length;
  return `${count} ${one}${count === 1 ? "" : "s"}`;
}

/** What the whole stack is, in a few words: "3 changes since main", or "vs main" with none yet. */
export function stackSummary(stack: Stack, one: string): string {
  if (!stack.base) return "";
  const held = reviewedStack(stack);
  return held.some((change) => !isUncommitted(change))
    ? `${countOf(held, one)}${stack.more ? " or more" : ""} since ${stack.base}`
    : `vs ${stack.base}`;
}
