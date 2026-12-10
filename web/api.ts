import type {
  ChangesResponse,
  CommitsResponse,
  Forge,
  PullRequestsResponse,
  ReviewResponse,
  Scope,
  ScopesResponse,
  Submission,
  UnchangedFiles,
  GrepMatch,
} from "../src/protocol.ts";
import { page } from "./page.ts";
import { keptScope } from "./saved.ts";
import { setForge, setHasStack, setJj } from "./ui.ts";

declare global {
  interface Window {
    /** The first review, asked for by index.html before any script loaded. */
    __YIN_REVIEW__?: Promise<Response>;
  }
}

/** A request with no answer at all: the network is down, or the review ended with its server. */
const UNREACHABLE = "Can't reach this Yin review. Check the connection, or start a new review.";

async function getJson<T>(path: string, request: Promise<Response> = fetch(path)): Promise<T> {
  const response = await request.catch((error: unknown) => {
    // A request called off was meant to stop; it says nothing of Yin.
    if (error instanceof DOMException && error.name === "AbortError") throw error;
    throw new Error(UNREACHABLE);
  });
  // A proxy in the way may answer an error with a page of its own, which is no JSON.
  const body = await response.json().catch(() => undefined);
  if (!response.ok || body === undefined) throw new Error(body?.error ?? "Yin could not read that.");
  return body as T;
}

export function scopeQuery(scope: Scope): URLSearchParams {
  const params = new URLSearchParams({ scope: scope.kind });
  if (scope.kind === "commits") {
    params.set("from", scope.from);
    params.set("to", scope.to);
  } else if (scope.kind === "changes") {
    params.set("from", scope.from);
    params.set("to", scope.to);
  } else if (scope.kind === "pr") params.set("pr", String(scope.number));
  if ("base" in scope && scope.base) params.set("base", scope.base);
  return params;
}

const readReview = (query: string, early?: Promise<Response>) =>
  getJson<ReviewResponse>(`/api/review${query}`, early).then((review) => {
    setJj(review.vcs === "jj");
    setHasStack(review.stack !== undefined);
    return sawForge(review);
  });

/** Reads a scope, or what Yin was opened with. */
export const loadReview = (scope?: Scope) => readReview(scope ? `?${scopeQuery(scope)}` : "");

/** The page's first read: what the tab had under review before a reload, else what Yin was opened
 * with. That also stands in for what Yin says can't be read again, as when its commits are gone;
 * `lost` then hears why. With no answer at all nothing is given up, and it can be tried again. */
export async function loadFirst(lost: (why: string) => void) {
  const early = window.__YIN_REVIEW__;
  window.__YIN_REVIEW__ = undefined;
  const kept = keptScope();
  try {
    return await readReview(kept, early);
  } catch (error) {
    if (!kept || (error instanceof Error && error.message === UNREACHABLE)) throw error;
    const review = await readReview("");
    lost(error instanceof Error ? error.message : String(error));
    return review;
  }
}

/** Each answer that names the forge says what to call its pull requests. */
const sawForge = <T extends { forge?: Forge }>(answer: T) => {
  if (answer.forge) setForge(answer.forge);
  return answer;
};

export const loadScopes = (base?: string) =>
  getJson<ScopesResponse>(base ? `/api/scopes?${new URLSearchParams({ base })}` : "/api/scopes").then(
    sawForge,
  );

/** A page of commits or pull requests: what `query` finds, from where the last page ended. */
function listPage<T>(
  path: string,
  query: string,
  after: string | undefined,
  signal: AbortSignal,
  base?: string,
) {
  const url = `${path}?${new URLSearchParams({ q: query, ...(after ? { after } : {}), ...(base ? { base } : {}) })}`;
  return getJson<T>(url, fetch(url, { signal }));
}

/** The first page is asked for with the base, so what that has already is told apart. */
export const loadCommits = (
  query: string,
  after: string | undefined,
  signal: AbortSignal,
  base: string | undefined,
) => listPage<CommitsResponse>("/api/commits", query, after, signal, after ? undefined : base);

export const loadChanges = () => getJson<ChangesResponse>("/api/changes");

export const loadPullRequests = (query: string, after: string | undefined, signal: AbortSignal) =>
  listPage<PullRequestsResponse>("/api/prs", query, after, signal).then(sawForge);

/** One side of a changed file, whole. A side that can't be read (too large, or a review read
 * again since) throws, so the diff stays as it was rather than taking it for an empty file. */
export const loadSide = async (key: string, side: "old" | "new", path: string) => {
  const response = await fetch(`/api/file?${new URLSearchParams({ key, side, path })}`);
  if (!response.ok) throw new Error(`Could not read ${path} (${response.status}).`);
  return response.text();
};

/**
 * One side of a changed file, read only if it is at most `max` bytes: its text, or the status it
 * could not be read with (413 for too long), never mistaken for an empty file.
 */
export const loadSideText = async (key: string, side: "old" | "new", path: string, max: number) => {
  const query = new URLSearchParams({ key, side, path, max: String(max) });
  const response = await fetch(`/api/file?${query}`).catch(() => undefined);
  return { status: response?.status ?? 0, text: response?.ok ? await response.text() : undefined };
};

export const loadUnchanged = (key: string) =>
  getJson<UnchangedFiles>(`/api/unchanged?${new URLSearchParams({ key })}`);

export const loadGrep = (key: string, text: string) =>
  getJson<GrepMatch[]>(`/api/grep?${new URLSearchParams({ key, q: text })}`);

/** A file the review leaves alone, whole. */
export async function loadUnchangedFile(key: string, path: string): Promise<string> {
  const response = await fetch(`/api/unchanged/file?${new URLSearchParams({ key, path })}`);
  if (response.ok) return response.text();
  const body = await response.json().catch(() => ({}));
  throw new Error(body.error ?? "Yin could not read that.");
}

let unsent = () => false;

addEventListener("pagehide", (event: PageTransitionEvent) => {
  // Tell Yin the page is really going (closed or reloaded), so it can end
  // the review at once. A tab that only sleeps sends nothing and is waited for.
  if (event.persisted) return;
  const params = new URLSearchParams(unsent() ? { page, unsent: "1" } : { page });
  navigator.sendBeacon(`/api/leave?${params}`, new Blob(["{}"], { type: "application/json" }));
});

export async function submit(submission: Submission) {
  const gone = "Yin is no longer running. Copy your feedback to send it yourself.";
  const response = await fetch("/api/submit", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(submission),
  }).catch(() => {
    throw new Error(gone);
  });
  if (response.status === 409) {
    const { error } = await response.json().catch(() => ({ error: "" }));
    throw new Error(`${error || "This review has already ended."} Copy your feedback to send it yourself.`);
  }
  if (!response.ok) throw new Error(gone);
}

/** Holds a stream open so Yin can tell when the tab is gone, and hears when the repository changes. */
export function stayConnected(hear: {
  lost: () => void;
  back: () => void;
  /** The repository's version, each time the stream connects and each time it moves. */
  changed: (version: number) => void;
  /** The run of Yin the stream reached, each time it connects. */
  session: (session: string) => void;
  unsent: () => boolean;
}) {
  unsent = hear.unsent;
  let source: EventSource;
  // Chrome retries a server that is gone forever without closing the stream.
  let silent: ReturnType<typeof setTimeout> | undefined;
  let again: ReturnType<typeof setTimeout> | undefined;
  function connect() {
    clearTimeout(again);
    source = new EventSource(`/api/live?${new URLSearchParams({ page })}`);
    source.addEventListener("changed", (event) => {
      const version = Number((event as MessageEvent<string>).data);
      if (Number.isSafeInteger(version)) hear.changed(version);
    });
    source.addEventListener("session", (event) => hear.session((event as MessageEvent<string>).data));
    source.onopen = () => {
      clearTimeout(silent);
      silent = undefined;
      hear.back();
    };
    source.onerror = () => {
      if (source.readyState !== EventSource.CLOSED) {
        silent ??= setTimeout(hear.lost, 4000);
        return;
      }
      // The browser gave up, as over a network that slept; the review may still be there.
      hear.lost();
      clearTimeout(again);
      again = setTimeout(connect, 2000);
    };
  }
  connect();
  const onShow = (event: PageTransitionEvent) => {
    if (event.persisted && source.readyState === EventSource.CLOSED) connect();
  };
  addEventListener("pageshow", onShow);
  return () => {
    removeEventListener("pageshow", onShow);
    clearTimeout(silent);
    clearTimeout(again);
    source.close();
  };
}
