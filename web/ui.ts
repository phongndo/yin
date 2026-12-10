//! What is open on the page. Commands open these from anywhere, so they live
//! outside the components that show them.

import { createRoot, createSignal } from "solid-js";
import type { Forge } from "../src/protocol.ts";
import { definitionOf, type Action } from "./commands.ts";
import type { IconName } from "./icons.gen.ts";
import { preferences } from "./settings.ts";

/**
 * A touch screen, or a window too narrow for two columns, keeps its own view of which panels are
 * open, and a touch screen its own layout: they start from the settings and are never written
 * back, since every device of the reviewer reads the same settings.
 */
const narrowQuery = matchMedia("(max-width: 860px)");
const touchQuery = matchMedia("(hover: none)");
const wideQuery = matchMedia("(min-width: 1200px)");
export const [narrow, setNarrow] = createSignal(narrowQuery.matches);
export const [touchOnly, setTouchOnly] = createSignal(touchQuery.matches);
const [wide, setWide] = createSignal(wideQuery.matches);
narrowQuery.addEventListener("change", (event) => setNarrow(event.matches));
touchQuery.addEventListener("change", (event) => setTouchOnly(event.matches));
wideQuery.addEventListener("change", (event) => setWide(event.matches));
export const keepsOwnView = () => narrow() || touchOnly();
/** A key to show beside a command, or none: a chord needs a keyboard, which a touch screen
 * without one lacks; a prefix typed in a search field works anywhere. */
export const keyHint = (keys: string | undefined) =>
  keys && touchOnly() && /[⌘⌃⌥⇧]|Ctrl|Alt|Shift/.test(keys) ? undefined : keys;

type Layout = "split" | "unified";
export const [ownLayoutChoice, setOwnLayout] = createSignal<"auto" | Layout>("auto");
export const shownLayout = (): Layout => {
  const choice = touchOnly() ? ownLayoutChoice() : preferences.settings.layout;
  if (choice !== "auto") return choice;
  return wide() ? "split" : "unified";
};
// On a narrow window the files and the comments are drawers over the diff, closed until asked for.
export const [ownFiles, setOwnFiles] = createRoot(() =>
  createSignal(() => !narrow() && preferences.settings.sidebarOpen),
);
export const [ownComments, setOwnComments] = createRoot(() =>
  createSignal(() => !narrow() && preferences.settings.commentsOpen),
);
export const [ownStackOpen, setOwnStackOpen] = createRoot(() =>
  createSignal(() => preferences.settings.stackOpen),
);
/** How tall the stack's list is dragged there, as the setting says it: what suits a desk does not a phone. */
export const [ownStackHeight, setOwnStackHeight] = createSignal(0);

export const [scopeOpen, setScopeOpen] = createSignal(false);
/**
 * The tab the scope picker opens on, when a command asks for one: the working tree's views and the
 * bases to compare with, the history (Jujutsu's log), or the pull requests.
 */
export type ScopeTab = "views" | "commits" | "prs";
export const [scopeTab, setScopeTab] = createSignal<ScopeTab>();

/** The change or commit picked last without Shift, beside the files or in the picker. */
let picked: string | undefined;
export const lastPicked = () => picked;
export const setLastPicked = (sha: string) => void (picked = sha);
export const [filterOpen, setFilterOpen] = createSignal(false);

/** Where the repository's pull requests are, once the server has said. */
export const [forge, setForge] = createSignal<Forge>();
/** What the forge calls its pull requests, and how it numbers them. */
export const requests = (): { one: string; many: string; mark: string; icon: IconName } =>
  forge() === "gitlab"
    ? { one: "merge request", many: "merge requests", mark: "!", icon: "merged" }
    : { one: "pull request", many: "pull requests", mark: "#", icon: "brandGithub" };

/** Whether the repository is Jujutsu's, once the server has said. */
export const [jj, setJj] = createSignal(false);
/** Whether the review came with the stack it is in. Where jj could not say, the page goes as for Git. */
export const [hasStack, setHasStack] = createSignal(false);

/** What the repository's tools call a stack and what is in it. */
const gitTerms = {
  whole: "Branch",
  wholeIcon: "branch",
  one: "commit",
  ref: "branch",
  refs: "branches",
  refIcon: "branch",
} as const;
const jjTerms = {
  whole: "Stack",
  wholeIcon: "layers",
  one: "change",
  ref: "bookmark",
  refs: "bookmarks",
  refIcon: "bookmarkFill",
} as const;
export const terms = () => (jj() && hasStack() ? jjTerms : gitTerms);

/** Jujutsu's own words for what a command does there. A "change" is no hunk of a diff. */
const jjWords: Partial<Record<Action, { label: string; icon?: IconName }>> = {
  reviewUncommitted: { label: "Review the working copy", icon: "at" },
};
const stackWords: typeof jjWords = {
  nextChange: { label: "Next hunk" },
  previousChange: { label: "Previous hunk" },
  reviewBranch: { label: "Review the stack", icon: "layers" },
  chooseBase: { label: "Compare against a bookmark…", icon: "bookmark" },
  chooseCommit: { label: "Review a change…" },
  stackUp: { label: "Up the stack", icon: "layers" },
  stackDown: { label: "Down the stack", icon: "layers" },
};
const wordsOf = (action: Action) =>
  jj() ? ((hasStack() ? stackWords[action] : undefined) ?? jjWords[action]) : undefined;
/** A command's label, in the words of the repository's tools. */
export const labelOf = (action: Action): string => {
  if (action === "choosePull") return `Review a ${requests().one}…`;
  return wordsOf(action)?.label ?? definitionOf(action).label;
};
export const iconOf = (action: Action): IconName => {
  if (action === "choosePull") return requests().icon;
  return wordsOf(action)?.icon ?? definitionOf(action).icon;
};
/** Whether the repository has what a command is for: Jujutsu has no staging area. */
export const hasAction = (action: Action): boolean => {
  if (action === "reviewStaged") return !jj();
  return (action !== "stackUp" && action !== "stackDown") || hasStack();
};

export type SettingsPage = "general" | "themes" | "typography" | "shortcuts";
export const [settingsOpen, setSettingsOpen] = createSignal(false);
export const [settingsPage, setSettingsPage] = createSignal<SettingsPage>("general");

/** The palette's open pages, the last one on screen; empty shows every command, undefined is closed. */
export const [palette, setPalette] = createSignal<Action[]>();
