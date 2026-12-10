//! What each command does, for its shortcut and the palette alike, and when its key works.

import { toast } from "@ui-sdk/solid/toast";
import type { Action } from "./commands.ts";
import type { DiffView } from "./diff.ts";
import type { Handler } from "./hotkeys.ts";
import { openPalette } from "./Palette.tsx";
import { defaults, preferences, restoreDefaults } from "./settings.ts";
import { stepStack, underReview } from "./stack.ts";
import { globalTarget, state, wholeFile, type Target } from "./state.ts";
import {
  filterOpen,
  hasAction,
  palette,
  scopeOpen,
  setOwnStackHeight,
  setScopeOpen,
  setScopeTab,
  setSettingsOpen,
  setSettingsPage,
  settingsOpen,
  shownLayout,
  terms,
  type ScopeTab,
  type SettingsPage,
} from "./ui.ts";

const { settings } = preferences;

/** Settings a command turns on and off. */
type Flag =
  | "wrap"
  | "wordDiff"
  | "foldGenerated"
  | "previewSvg"
  | "previewMarkdown"
  | "wholeFiles"
  | "groupByKind"
  | "ligatures";

export function createHandlers(page: {
  diff: () => DiffView | undefined;
  currentFile: () => string | undefined;
  finish: () => void;
  copyFeedback: () => void;
  refresh: () => void;
  comment: () => void;
  compose: (target: Target) => void;
  toggleViewed: (file: string) => boolean;
  togglePreview: (file: string) => boolean;
  step: (direction: 1 | -1) => void;
  stepComment: (direction: 1 | -1) => void;
  nextUnviewed: () => void;
  isCollapsed: (file: string) => boolean;
  setFileCollapsed: (file: string, collapsed: boolean) => void;
  toggleAll: () => void;
  chooseLayout: (layout: "split" | "unified" | "auto") => void;
  setSidebar: (toggle: (shown: boolean) => boolean) => void;
  commentsShown: () => boolean;
  setComments: (shown: boolean) => void;
}) {
  const { diff } = page;
  const running = () => !state.isSent() && palette() === undefined;
  /** Whether nothing covers the page: most keys work only then. */
  const idle = () => running() && !settingsOpen() && !scopeOpen() && !filterOpen();
  const flip = (name: Flag) => ({ run: () => preferences.update({ [name]: !settings[name] }) });
  const choose = (action: Action) => ({ run: () => openPalette(action) });
  const openSettings = (settingsPage?: SettingsPage) => {
    if (settingsPage) setSettingsPage(settingsPage);
    setSettingsOpen(true);
  };
  /** Opens the scope picker on `tab`, wherever it was asked from. */
  const openScope = (tab: ScopeTab) => {
    setScopeTab(tab);
    setScopeOpen(true);
  };
  const base = () => {
    const review = state.review();
    if (review?.stack) return review.stack.base;
    return review?.scope.kind === "all" ? review.scope.base : undefined;
  };
  /** Reviews the change above or below in the stack, or the commit in the branch. */
  const step = (direction: 1 | -1) => {
    const review = state.review();
    if (!review?.stack) return;
    // Pressed again before the last is read, it goes on from that, where it is in this stack.
    const coming = state.coming();
    const known = coming?.kind === "all" || underReview(review.stack.changes, coming).length > 0;
    const next = stepStack(review.stack, coming && known ? coming : review.scope, direction);
    if (next) void state.load(next);
    else
      toast.info(`This is the ${direction < 0 ? "top" : "bottom"} of the ${terms().whole.toLowerCase()}.`, {
        id: "hint",
      });
  };
  const withCurrentFile = (run: (file: string) => void) => () => {
    const file = page.currentFile();
    if (file) run(file);
  };

  const handlers: Record<Action, Handler> = {
    palette: { run: () => openPalette(), enabled: () => running() && !settingsOpen() },
    finish: { run: page.finish },
    copyFeedback: { run: page.copyFeedback },
    viewed: {
      run: withCurrentFile((file) => {
        if (page.toggleViewed(file)) page.step(1);
      }),
    },
    refresh: { run: page.refresh },

    comment: { run: page.comment },
    fileComment: { run: withCurrentFile((file) => page.compose(wholeFile(file))) },
    globalComment: { run: () => page.compose(globalTarget) },
    nextComment: { run: () => page.stepComment(1) },
    previousComment: { run: () => page.stepComment(-1) },
    goToComment: choose("goToComment"),
    editComment: choose("editComment"),
    deleteComment: choose("deleteComment"),
    clearSelection: { run: () => diff()?.clearSelection() },

    nextChange: { run: () => void diff()?.stepChange(1) },
    previousChange: { run: () => void diff()?.stepChange(-1) },
    nextFile: { run: () => page.step(1) },
    previousFile: { run: () => page.step(-1) },
    nextUnviewed: { run: page.nextUnviewed },
    goToFile: choose("goToFile"),
    search: { run: () => openPalette(undefined, "#"), enabled: () => running() && !settingsOpen() },
    grep: { run: () => openPalette(undefined, "/"), enabled: () => running() && !settingsOpen() },
    clearSearch: { run: () => state.setNameQuery("") },
    find: { run: () => diff()?.find() },

    scope: { run: () => setScopeOpen((shown) => !shown), enabled: () => idle() || scopeOpen() },
    reviewBranch: { run: () => void state.load({ kind: "all", base: base() }) },
    reviewUncommitted: {
      run: () => void state.load({ kind: "uncommitted", base: state.review()?.stack?.base }),
    },
    reviewStaged: {
      run: () => void state.load({ kind: "staged", base: state.review()?.stack?.base }),
      enabled: () => idle() && hasAction("reviewStaged"),
    },
    stackUp: { run: () => step(-1), enabled: () => idle() && hasAction("stackUp") },
    stackDown: { run: () => step(1), enabled: () => idle() && hasAction("stackDown") },
    chooseBase: choose("chooseBase"),
    // Commits and pull requests are many: the picker pages and searches them.
    chooseCommit: { run: () => openScope("commits") },
    choosePull: { run: () => openScope("prs") },

    foldFile: { run: withCurrentFile((file) => page.setFileCollapsed(file, !page.isCollapsed(file))) },
    foldAll: { run: page.toggleAll },
    layout: { run: () => page.chooseLayout(shownLayout() === "split" ? "unified" : "split") },
    layoutAuto: { run: () => page.chooseLayout("auto") },
    wrap: flip("wrap"),
    wordDiff: flip("wordDiff"),
    indicators: {
      run: () => preferences.update({ indicators: settings.indicators === "bars" ? "classic" : "bars" }),
    },
    contrast: choose("contrast"),
    foldGenerated: flip("foldGenerated"),
    preview: {
      run: withCurrentFile((file) => {
        if (!page.togglePreview(file)) toast.info("This file has no preview.", { id: "hint" });
      }),
    },
    previewSvg: flip("previewSvg"),
    previewMarkdown: flip("previewMarkdown"),
    wholeFiles: flip("wholeFiles"),
    groupByKind: flip("groupByKind"),
    sidebar: { run: () => page.setSidebar((shown) => !shown) },
    sidebarSide: {
      run: () => preferences.update({ sidebarSide: settings.sidebarSide === "left" ? "right" : "left" }),
    },
    sidebarWidth: {
      run: () => {
        const { sidebarWidth, commentsWidth, stackHeight } = defaults;
        preferences.update({ sidebarWidth, commentsWidth, stackHeight });
        setOwnStackHeight(stackHeight);
      },
    },
    showFiles: { run: () => page.setSidebar(() => true) },
    showComments: { run: () => page.setComments(!page.commentsShown()) },
    showUnchanged: {
      run: () => {
        page.setSidebar(() => true);
        state.setShowUnchanged((shown) => !shown);
      },
    },
    backToReview: { run: () => state.stopBrowsing() },
    filterFiles: choose("filterFiles"),
    clearFilter: { run: () => state.clearFilter() },

    appearance: choose("appearance"),
    lightTheme: choose("lightTheme"),
    darkTheme: choose("darkTheme"),
    codeFont: choose("codeFont"),
    uiFont: choose("uiFont"),
    codeBigger: { run: () => preferences.step("codeSize", 1) },
    codeSmaller: { run: () => preferences.step("codeSize", -1) },
    linesTaller: { run: () => preferences.step("lineHeight", 1) },
    linesShorter: { run: () => preferences.step("lineHeight", -1) },
    codeBolder: { run: () => preferences.step("codeWeight", 1) },
    codeLighter: { run: () => preferences.step("codeWeight", -1) },
    textBigger: { run: () => preferences.step("textSize", 1) },
    textSmaller: { run: () => preferences.step("textSize", -1) },
    textBolder: { run: () => preferences.step("uiWeight", 1) },
    textLighter: { run: () => preferences.step("uiWeight", -1) },
    ligatures: flip("ligatures"),

    settings: { run: () => openSettings(), enabled: running },
    shortcuts: { run: () => openSettings("shortcuts") },
    settingsThemes: { run: () => openSettings("themes") },
    settingsTypography: { run: () => openSettings("typography") },
    restoreDefaults: { run: restoreDefaults },
  };
  return { handlers, idle };
}
