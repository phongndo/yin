//! The file tree: what changed, or exploring, the whole repository with changes
//! marked. Exploring, a file opens on its own in place of the review; otherwise a
//! changed file opens in the review.

import { type JSX } from "@solidjs/web";
import { createMemo, createStore, For, Show } from "solid-js";
import {
  Popover,
  PopoverContent,
  PopoverDescription,
  PopoverTitle,
  PopoverTrigger,
} from "@ui-sdk/solid/popover";
import { Icon } from "./Icon.tsx";
import { SearchField } from "./SearchField.tsx";
import { search } from "./search.ts";
import { preferences } from "./settings.ts";
import { filterOptions, kindIcons, readCatalogWhen, toggleHidden } from "./filterMenu.ts";
import { kindOf, kinds, state, statuses, type Kind } from "./state.ts";
import { StackPanel } from "./Stack.tsx";
import { Tree, treeStatus } from "./Tree.tsx";
import { filterOpen, jj, setFilterOpen } from "./ui.ts";
import { capitalize } from "./words.ts";

/**
 * One choice of the filter menu: checked when on, whatever "on" means for it (an "only" applied,
 * or a kind still shown), as the palette's filter page checks them.
 */
function FilterRow(props: {
  on: boolean;
  title: string;
  mark: JSX.Element;
  onPick: (only: boolean) => void;
  children: JSX.Element;
}) {
  return (
    <button
      class="menu-item filter-row"
      aria-pressed={props.on ? "true" : "false"}
      title={props.title}
      onClick={(event) => props.onPick(event.altKey)}
    >
      <span class="status">{props.mark}</span>
      <span class="filter-label">{props.children}</span>
      <span class="menu-check" aria-hidden="true">
        <Show when={props.on}>
          <Icon name="check" />
        </Show>
      </span>
    </button>
  );
}

export function Sidebar(props: {
  /** Opens a file: exploring, on its own; otherwise a changed one in the review, an unchanged one on its own. */
  onOpen: (path: string) => void;
  /** Closes it where it is a drawer over the diff. */
  onClose: () => void;
}) {
  const query = state.nameQuery;
  const setQuery = state.setNameQuery;
  // The whole repository is read the first time it is shown.
  readCatalogWhen(state.showUnchanged);
  // Grouped, the change's files sit in a section per kind, in the order the diff shows them.
  const grouped = () => preferences.settings.groupByKind && !state.showUnchanged();
  const sections = createMemo(() =>
    kinds.flatMap((kind) => {
      const files = state.visibleFiles().filter((file) => kindOf(file) === kind);
      return files.length
        ? [{ kind, paths: files.map((file) => file.name), status: treeStatus(files, false) }]
        : [];
    }),
  );
  // Sections folded away.
  const [folded, setFolded] = createStore<Partial<Record<Kind, boolean>>>({});
  /** The tree's files, filtered by name too: what changed, or exploring every file. */
  const paths = state.treePaths;
  // A name searched for opens the folders it is in.
  const expansion = () => (query().trim() || !state.showUnchanged() ? "open" : "closed");
  // Among changes alone most files are modified, so only the others are marked; among every file, all are.
  /** The changed files the reader marked viewed, ticked in the tree. */
  const viewed = createMemo(
    () => new Set(state.files().flatMap((file) => (state.isViewed(file.name) ? [file.name] : []))),
  );
  const status = createMemo(() => treeStatus(state.visibleFiles(), state.showUnchanged()));
  const present = filterOptions;
  const filtered = state.isFiltered;

  return (
    <aside class="sidebar" id="sidebar" aria-label="Files">
      <div class="side-head">
        <h2 class="side-title">Files</h2>
        <SearchField
          value={query()}
          onInput={setQuery}
          onEnter={() => {
            const best = search(
              paths().map((path) => ({ label: path, path: true })),
              query(),
            )[0];
            if (best) props.onOpen(best.entry.label);
          }}
          placeholder={state.showUnchanged() ? "Search all files" : "Search files"}
          label="Search files"
          title="Filter the files · Enter opens the best match"
          clearAction="clearSearch"
        />
        <button
          class={{ "icon-button": true, active: state.showUnchanged() }}
          aria-pressed={state.showUnchanged() ? "true" : "false"}
          title={preferences.hint(
            state.showUnchanged() ? "Show only what changed" : "Explore: every file in the repository",
            "showUnchanged",
          )}
          onClick={() => state.setShowUnchanged((shown) => !shown)}
        >
          <Icon name="folder" />
        </button>
        <Popover open={filterOpen()} onOpenChange={setFilterOpen}>
          <PopoverTrigger
            class={{ "icon-button": true, active: filtered() }}
            title={filtered() ? "Filtered" : `Filter by kind or ${jj() ? "status" : "Git status"}`}
          >
            <Icon name="filter" />
          </PopoverTrigger>
          <PopoverContent class="menu filter-menu" side="bottom" align="end" sideOffset={6}>
            <div class="filter-head">
              <PopoverTitle class="menu-title">Filter</PopoverTitle>
              <button class="link" disabled={!filtered()} onClick={() => state.clearFilter()}>
                Clear
              </button>
            </div>
            <PopoverDescription class="sr-only">Option-click shows only that one.</PopoverDescription>
            <div class="menu-group">
              <span class="menu-label">Only</span>
              <FilterRow
                on={state.onlyUnviewed()}
                title="Only files not marked viewed"
                mark={<Icon name="checkCircle" />}
                onPick={() => state.setOnlyUnviewed((only) => !only)}
              >
                Not viewed
              </FilterRow>
              <FilterRow
                on={state.onlyCommented()}
                title="Only files with comments"
                mark={<Icon name="comment" />}
                onPick={() => state.setOnlyCommented((only) => !only)}
              >
                With comments
              </FilterRow>
            </div>
            <Show when={present().kinds.length}>
              <div class="menu-group">
                <span class="menu-label">Kind</span>
                <For each={present().kinds}>
                  {(kind) => (
                    <FilterRow
                      on={!state.hiddenKinds().has(kind)}
                      title="Option-click to show only these"
                      mark={<Icon name={kindIcons[kind]} />}
                      onPick={(only) =>
                        state.setHiddenKinds(
                          toggleHidden(state.hiddenKinds(), kinds, kind, only, present().kinds),
                        )
                      }
                    >
                      {capitalize(kind)}
                    </FilterRow>
                  )}
                </For>
              </div>
            </Show>
            <Show when={present().statuses.length}>
              <div class="menu-group">
                <span class="menu-label">{jj() ? "Status" : "Git status"}</span>
                <For each={present().statuses}>
                  {(status) => (
                    <FilterRow
                      on={!state.hiddenStatuses().has(status)}
                      title="Option-click to show only these"
                      mark={<span class={`status-${status}`}>{status[0]!.toUpperCase()}</span>}
                      onPick={(only) =>
                        state.setHiddenStatuses(
                          toggleHidden(state.hiddenStatuses(), statuses, status, only, present().statuses),
                        )
                      }
                    >
                      {capitalize(status)}
                    </FilterRow>
                  )}
                </For>
              </div>
            </Show>
          </PopoverContent>
        </Popover>
        <button class="icon-button narrow-only" title="Hide the files" onClick={() => props.onClose()}>
          <Icon name="x" />
        </button>
      </div>

      {/* The tree takes focus inside its shadow root, where the panel can't see it. */}
      <div class="side-body" tabindex={-1}>
        <Show
          when={!state.showUnchanged() || Array.isArray(state.catalog())}
          fallback={
            <p class="empty">
              {state.catalog() instanceof Error ? (state.catalog() as Error).message : "Reading the files…"}
            </p>
          }
        >
          {/* Nothing to list says why: no changes, or none the filter leaves. */}
          <Show when={state.review() && !state.loading() && paths().length === 0}>
            <p class="empty">{filtered() ? "No files match." : "No changes to review."}</p>
          </Show>
          <Show
            when={grouped()}
            fallback={
              <Tree
                paths={paths()}
                status={status()}
                quietFolders={!state.showUnchanged()}
                expansion={expansion()}
                viewed={viewed()}
                onOpen={props.onOpen}
              />
            }
          >
            <For each={sections()} keyed={(section) => section.kind}>
              {(section) => (
                <section class="kind-section" aria-label={capitalize(section().kind)}>
                  <button
                    class={{ "kind-head": true, closed: folded[section().kind] ?? false }}
                    aria-expanded={folded[section().kind] ? "false" : "true"}
                    onClick={() =>
                      setFolded((s) => {
                        s[section().kind] = !s[section().kind];
                      })
                    }
                  >
                    <Icon name="chevronSm" />
                    <Icon name={kindIcons[section().kind]} />
                    <span class="kind-name">{capitalize(section().kind)}</span>
                    <span class="kind-count">{section().paths.length}</span>
                  </button>
                  <Show when={!folded[section().kind]}>
                    <Tree
                      paths={section().paths}
                      status={section().status}
                      quietFolders
                      expansion="open"
                      fit
                      viewed={viewed()}
                      onOpen={props.onOpen}
                    />
                  </Show>
                </section>
              )}
            </For>
          </Show>
        </Show>
      </div>
      <StackPanel />
    </aside>
  );
}
