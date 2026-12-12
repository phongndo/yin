//! The JSON the page and the server exchange. It mirrors `src/protocol.ts`,
//! which the page imports; field names follow it exactly.

use serde::{Deserialize, Serialize};

use crate::parts::Patch;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    All,
    Uncommitted,
    Staged,
}

impl Mode {
    pub fn parse(value: &str) -> Option<Mode> {
        match value {
            "all" => Some(Mode::All),
            "uncommitted" => Some(Mode::Uncommitted),
            "staged" => Some(Mode::Staged),
            _ => None,
        }
    }
}

/// What keeps the repository's history.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Vcs {
    Git,
    Jj,
}

/// Where its pull requests are: GitHub's, or GitLab's merge requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Forge {
    Github,
    Gitlab,
}

/// What is under review: a view of the working tree, a run of commits, a run of the stack's changes
/// as `Change::id` names them, or a pull request. Jujutsu's changes keep their ids as they are
/// rewritten, so reading them again shows them as they are now. `base` is what the stack is counted
/// from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Scope {
    All {
        #[serde(skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    Uncommitted {
        #[serde(skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    Staged {
        #[serde(skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    Commits {
        from: String,
        to: String,
    },
    Changes {
        from: String,
        to: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        base: Option<String>,
    },
    Pr {
        number: u64,
    },
}

impl Scope {
    pub fn view(mode: Mode, base: Option<String>) -> Scope {
        match mode {
            Mode::All => Scope::All { base },
            Mode::Uncommitted => Scope::Uncommitted { base },
            Mode::Staged => Scope::Staged { base },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Comment {
    pub id: String,
    pub file: String,
    /// "additions" or "deletions".
    pub side: String,
    /// The first line, or 0 for the whole file, or with no file the whole change.
    pub start: u64,
    pub end: u64,
    pub body: String,
    #[serde(default)]
    pub excerpt: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewResponse {
    pub repository: String,
    pub branch: String,
    pub scope: Scope,
    pub scope_key: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub vcs: Vcs,
    /// Where a pull request under review was read from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forge: Option<Forge>,
    pub patch: Patch,
    /// Names this run, so a reloaded tab finds its own comments and no other run's.
    pub session: String,
    /// Names this read of the review: an image is served only to the read it belongs to.
    pub read: u64,
    /// The repository's version when it was read, of this run: the live stream says the newer.
    pub version: u64,
    /// Each changed file's paths as Git recorded them, in the patch's order; none for a pull request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<ChangedPaths>>,
    /// The stack around what is under review; none when there are no commits, or jj could not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack: Option<Stack>,
}

/// A changed file's paths before and after; one it lacks, or cannot name in UTF-8, is absent.
#[derive(Debug, Serialize)]
pub struct ChangedPaths {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<String>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    pub sha: String,
    pub short: String,
    pub subject: String,
    pub author: String,
    pub when: String,
    /// How a scope names it, and its id as `Change` has it, where those can be said.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<ChangeName>,
    /// As `Change` has them.
    pub parents: Vec<String>,
    pub bookmarks: Vec<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ChangeName {
    pub id: String,
    pub short: String,
    pub unique: usize,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// One of a stack: a change of Jujutsu's, by the id it keeps as it is rewritten, or a commit of
/// Git's. What Git has not committed is one too, with no id of its own to show (`short` is empty).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    /// Names it in a scope: its change id, or its commit's in Git and where several share a change id.
    pub id: String,
    /// That id as it is shown, whose first `unique` letters are enough to name it.
    pub short: String,
    pub unique: usize,
    /// Its commit as it is now.
    pub sha: String,
    /// The commits it was made on, the first first; the root commit is left out.
    pub parents: Vec<String>,
    pub description: String,
    pub author: String,
    pub when: String,
    /// Bookmarks or branches on it: its own, and a remote's (`main@origin`, `origin/main`) where
    /// that differs.
    pub bookmarks: Vec<String>,
    /// It is the working copy, or Git's uncommitted work: what it holds is on disk.
    #[serde(skip_serializing_if = "is_false")]
    pub working_copy: bool,
    /// It may not be rewritten: in Git, said only of one `apart`, which the base has.
    #[serde(skip_serializing_if = "is_false")]
    pub immutable: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub conflict: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub divergent: bool,
    /// It changes nothing; never said of Jujutsu's working copy, nor of a merge.
    #[serde(skip_serializing_if = "is_false")]
    pub empty: bool,
}

/// Changes in the order a graph of them is drawn: each before its parents, a line at a time.
/// `/api/changes` answers Jujutsu's log so: every change that may still be rewritten, and what
/// they are made on.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Changes {
    pub changes: Vec<Change>,
    /// There are more, older ones.
    #[serde(skip_serializing_if = "is_false")]
    pub more: bool,
}

/// The line of changes a review is in, or Git's branch: those since `base`, newest first.
#[derive(Clone, Debug, Serialize)]
pub struct Stack {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(flatten)]
    pub changes: Changes,
    /// What is under review, when the line has it not: the base does, or Git rewrote it since.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub apart: Option<Change>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopesResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub branches: Vec<String>,
    /// Where its pull requests are, as far as its remote's name tells.
    pub forge: Forge,
}

/// `/api/commits`: a page of the history of HEAD and the lines of work beside it, each commit
/// before those it was made on, or of what a search finds there; and where the next page starts.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitsResponse {
    pub commits: Vec<Commit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    /// With the first page, the newest commits that are settled: they, and all they are made on,
    /// the base has, or Jujutsu will not rewrite.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub settled: Vec<String>,
}

/// `/api/prs`: a page of pull requests (GitLab's merge requests), and where the next page starts.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestsResponse {
    pub forge: Forge,
    pub pulls: Vec<PullRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub head: String,
    pub base: String,
    pub updated: String,
    pub draft: bool,
    /// "open", "closed" or "merged".
    pub state: String,
}

// `/api/unchanged` answers `UnchangedFiles`, a plain list of paths (server.rs).

/// A line with the text searched for, in a file the page may open: changed, or left alone.
#[derive(Debug, Serialize)]
pub struct GrepMatch {
    pub file: String,
    pub line: u64,
    pub text: String,
}

/// A finished review; with no comments, it passed. They have no default, so a
/// malformed request never reads as that.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Submission {
    pub comments: Vec<Comment>,
    /// The run of Yin the page drew its review from; another run refuses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}
