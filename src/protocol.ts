//! The shapes the page and the server exchange. The server mirrors them in
//! `cli/src/protocol.rs`; change both together (tests/contract.test.ts checks).

export type Mode = "all" | "uncommitted" | "staged";

/** What keeps the repository's history. Jujutsu has no staging area. */
export type Vcs = "git" | "jj";

/** Where its pull requests are: GitHub's, or GitLab's merge requests. */
export type Forge = "github" | "gitlab";

/**
 * What is under review: a view of the working tree, a run of commits, a run of the stack's changes
 * as `Change.id` names them, or a pull request. Jujutsu's changes keep their ids as they are
 * rewritten, so reading them again shows them as they are now. `base` is what the stack is counted
 * from.
 */
export type Scope =
  | { kind: Mode; base?: string }
  | { kind: "commits"; from: string; to: string }
  | { kind: "changes"; from: string; to: string; base?: string }
  | { kind: "pr"; number: number };

export interface Commit {
  sha: string;
  short: string;
  subject: string;
  author: string;
  when: string;
  /** How a scope names it, and its id as `Change` has it, where those can be said. */
  change?: Pick<Change, "id" | "short" | "unique">;
  /** As `Change` has them. */
  parents: string[];
  bookmarks: string[];
  tags: string[];
}

/**
 * One of a stack: a change of Jujutsu's, by the id it keeps as it is rewritten, or a commit of
 * Git's. What Git has not committed is one too, with no id of its own to show (`short` is empty).
 */
export interface Change {
  /** Names it in a scope: its change id, or its commit's in Git and where several share a change id. */
  id: string;
  /** That id as it is shown, whose first `unique` letters are enough to name it. */
  short: string;
  unique: number;
  /** Its commit as it is now. */
  sha: string;
  /** The commits it was made on, the first first; the root commit is left out. */
  parents: string[];
  description: string;
  author: string;
  when: string;
  /** Bookmarks or branches on it: its own, and a remote's (`main@origin`, `origin/main`) where that differs. */
  bookmarks: string[];
  /** It is the working copy, or Git's uncommitted work: what it holds is on disk. */
  workingCopy?: boolean;
  /** It may not be rewritten: in Git, said only of one `apart`, which the base has. */
  immutable?: boolean;
  conflict?: boolean;
  divergent?: boolean;
  /** It changes nothing; never said of Jujutsu's working copy, nor of a merge. */
  empty?: boolean;
}

/** Changes in the order a graph of them is drawn: each before its parents, a line at a time. */
export interface Changes {
  changes: Change[];
  /** There are more, older ones. */
  more?: boolean;
}

/** The line of changes a review is in, or Git's branch: those since `base`, newest first. */
export interface Stack extends Changes {
  base?: string;
  /** What is under review, when the line has it not: the base does, or Git rewrote it since. */
  apart?: Change;
}

export interface PullRequest {
  number: number;
  title: string;
  author: string;
  head: string;
  base: string;
  updated: string;
  draft: boolean;
  state: "open" | "closed" | "merged";
}

export type Side = "additions" | "deletions";

export interface Comment {
  id: string;
  file: string;
  side: Side;
  /** First and last line, inclusive, numbered on `side`; 0 for the whole file, or with no file the whole change. */
  start: number;
  end: number;
  body: string;
  /** The commented lines as they read when the comment was written. */
  excerpt: string[];
  /** What was under review when the comment was written, when not the working tree. */
  scope?: string;
  /** Milliseconds since the epoch. */
  createdAt?: number;
}

export interface ReviewResponse {
  repository: string;
  branch: string;
  scope: Scope;
  /** Names this review's files for context reads. */
  scopeKey: string;
  label: string;
  base?: string;
  vcs: Vcs;
  /** Where a pull request under review was read from. */
  forge?: Forge;
  patch: string;
  /** Names this run, so a reloaded tab finds its own comments and no other run's. */
  session: string;
  /** Names this read of the review: an image is served only to the read it belongs to. */
  read: number;
  /** The repository's version when it was read, of this run: the live stream says the newer. */
  version: number;
  /** Each changed file's paths as Git recorded them, in the patch's order; none for a pull request. */
  files?: ChangedPaths[];
  /** The stack around what is under review; none when there are no commits, or jj could not say. */
  stack?: Stack;
}

/** A changed file's paths before and after; one it lacks, or cannot name in UTF-8, is absent. */
export interface ChangedPaths {
  old?: string;
  new?: string;
}

export interface ScopesResponse {
  base?: string;
  branches: string[];
  /** Where its pull requests are, as far as its remote's name tells. */
  forge: Forge;
}

/**
 * `/api/commits`: a page of the history of HEAD and the lines of work beside it, each commit before
 * those it was made on, or of what a search finds there.
 */
export interface CommitsResponse {
  commits: Commit[];
  /** Where the next page starts; absent on the last. */
  next?: string;
  /**
   * With the first page, the newest commits that are settled: they, and all they are made on, the
   * base has, or Jujutsu will not rewrite.
   */
  settled?: string[];
}

/** `/api/changes`: Jujutsu's log: every change that may still be rewritten, and what they are made on. */
export type ChangesResponse = Changes;

/** `/api/prs`: a page of pull requests (GitLab's merge requests). */
export interface PullRequestsResponse {
  forge: Forge;
  pulls: PullRequest[];
  next?: string;
}

/** `/api/unchanged`: the files a review leaves alone, which can be opened whole for context. */
export type UnchangedFiles = string[];

/** `/api/grep`: a line with the text searched for, in a file the page may open (changed or not), capitals only matching capitals. */
export interface GrepMatch {
  file: string;
  line: number;
  text: string;
}

/** A finished review; with no comments, it passed. */
export interface Submission {
  comments: Comment[];
  /** The run of Yin the page drew its review from; another run refuses it. */
  session?: string;
}
