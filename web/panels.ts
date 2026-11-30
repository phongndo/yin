//! The two side panels, the file tree and the comments: whether each is open, and how wide. A
//! device that keeps its own view opens its panels for itself (ui.ts); on a narrow window they
//! are drawers, so one opening closes the other.

import { createMemo, createSignal } from "solid-js";
import { preferences } from "./settings.ts";
import { keepsOwnView, narrow, ownComments, ownFiles, setOwnComments, setOwnFiles } from "./ui.ts";

const { settings } = preferences;

/** The narrowest a panel goes. */
export const minWidth = 180;

export function createPanels() {
  const sidebar = () => (keepsOwnView() ? ownFiles() : settings.sidebarOpen);
  const setSidebar = (toggle: (shown: boolean) => boolean) => {
    if (!keepsOwnView()) return preferences.update({ sidebarOpen: toggle(settings.sidebarOpen) });
    const shown = toggle(ownFiles());
    setOwnFiles(shown);
    if (shown && narrow()) setOwnComments(false);
  };
  const commentsShown = () => (keepsOwnView() ? ownComments() : settings.commentsOpen);
  const setComments = (shown: boolean) => {
    if (!keepsOwnView()) return preferences.update({ commentsOpen: shown });
    setOwnComments(shown);
    if (shown && narrow()) setOwnFiles(false);
  };

  const [viewportWidth, setViewportWidth] = createSignal(innerWidth);
  // A drag updates the panel immediately. Only its final width is shared with other windows.
  const [sidebarWanted, setSidebarWidth] = createSignal(() => settings.sidebarWidth);
  const [commentsWanted, setCommentsWidth] = createSignal(() => settings.commentsWidth);
  // A panel takes at most half the window and, with both open, leaves the diff 320px beside the
  // other as it is. The sidebar is fitted first, so a window too narrow for both takes from the comments.
  const fit = (width: number, max: number) => Math.max(minWidth, Math.min(width, max));
  const half = () => Math.floor(viewportWidth() / 2);
  const room = (other: number) =>
    sidebar() && commentsShown() ? viewportWidth() - 320 - other : Number.POSITIVE_INFINITY;
  const sidebarWidth = createMemo(() => fit(sidebarWanted(), Math.min(half(), room(minWidth))));
  const commentsWidth = createMemo(() => fit(commentsWanted(), Math.min(half(), room(sidebarWidth()))));
  const sidebarMax = () => fit(half(), room(commentsWidth()));
  const commentsMax = () => fit(half(), room(sidebarWidth()));

  return {
    sidebar,
    setSidebar,
    commentsShown,
    setComments,
    setViewportWidth,
    sidebarWidth,
    commentsWidth,
    setSidebarWidth,
    setCommentsWidth,
    sidebarMax,
    commentsMax,
  };
}
