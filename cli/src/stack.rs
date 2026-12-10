//! The stack a review is in: in Jujutsu its line of changes (`jj.rs`), in Git the commits of the
//! branch. Git's is said in the same shape, so the page goes through both alike; what is not
//! committed yet heads it, as the working-copy change does jj's.

use std::path::Path;

use crate::git::{self, Result};
use crate::protocol::{Change, Changes, Scope, Stack};

/// The most changes a page lists.
pub const LISTED: usize = 100;
/// How many changes stand for the stack where there is no base to count it from.
pub const RECENT: usize = 12;

/// What names Git's uncommitted work where a commit's id would: the files on disk.
pub const UNCOMMITTED: &str = "uncommitted";

/// Whether a run of Git's commits goes on to the files on disk, whichever way round it is named.
pub fn on_disk(from: &str, to: &str) -> bool {
    from == UNCOMMITTED || to == UNCOMMITTED
}

/// A run of changes as it is now.
pub struct Changed {
    /// The commits it starts and ends at.
    pub from: String,
    pub to: String,
    /// It ends at the working copy, whose files are read from disk.
    pub on_disk: bool,
    pub label: String,
}

/// The stack around what `scope` reviews, counted from `base`. `dirty` is whether anything is
/// uncommitted, which only Git's says.
pub async fn read(root: &Path, scope: &Scope, base: Option<String>, dirty: bool) -> Result<Stack> {
    let around = match scope {
        Scope::Changes { to, .. } => Some(to.as_str()),
        // As the command line names them, which jj has by its changes.
        Scope::Commits { to, .. } if crate::jj::of(root).is_none() => Some(to.as_str()),
        _ => None,
    };
    if crate::jj::of(root).is_some() {
        return crate::jj::stack(root, base, around).await;
    }
    let head = git::head_and_branch(root).await?.commit.ok_or("There are no commits yet.")?;
    // Each line of a branch that merged others on its own, as jj's are. Without a base that order
    // would take reading the whole history, so it is the one line.
    let since = match &base {
        Some(base) => Some(git::commit_named(root, base).await?),
        None => None,
    };
    let (order, range, most) = match &since {
        Some(since) => ("--topo-order", format!("{since}..{head}"), LISTED),
        None => ("--first-parent", head.clone(), RECENT),
    };
    let around = async {
        let Some(id) = around.filter(|id| *id != UNCOMMITTED) else { return Ok(None) };
        let mut found = log(root, &["--max-count=1", &git::resolve_commit(root, id).await?]).await?;
        if let (Some(one), Some(since)) = (found.first_mut(), &since) {
            one.immutable = git::git(root, &["merge-base", "--is-ancestor", &one.sha, since]).await.is_ok();
        }
        Ok(found.pop())
    };
    let limit = format!("--max-count={}", most + 1);
    let line = [order, &limit, &range];
    let line = log(root, &line);
    let (mut commits, around) = tokio::try_join!(line, around)?;
    let more = commits.len() > most;
    commits.truncate(most);
    let apart = around.filter(|one| !commits.iter().any(|listed| listed.sha == one.sha));
    commits.insert(
        0,
        Change {
            id: UNCOMMITTED.into(),
            sha: UNCOMMITTED.into(),
            parents: vec![head],
            description: "Uncommitted changes".into(),
            working_copy: true,
            empty: !dirty,
            ..Change::default()
        },
    );
    Ok(Stack { base, changes: Changes { changes: commits, more }, apart })
}

/// The least letters of an id Git takes for one.
const LEAST: &str = "--abbrev=4";
/// How many letters of an id are shown, more where those name several.
const SHORT: usize = 7;

fn short(sha: &str, unique: usize) -> String {
    sha[..SHORT.max(unique).min(sha.len())].to_string()
}

/// The commits `git log` finds, with what is said of each.
async fn log(root: &Path, args: &[&str]) -> Result<Vec<Change>> {
    const FORMAT: &str = "--format=%H%x00%h%x00%P%x00%B%x00%an%x00%ct%x00%D";
    let branches = ["--decorate=full", "--decorate-refs=refs/heads/", "--decorate-refs=refs/remotes/"];
    let out = git::git(root, &[&["log", "-z", LEAST, FORMAT], &branches[..], args, &["--"]].concat()).await?;
    let now = crate::history::now();
    let fields: Vec<&str> = out.split('\0').collect();
    let commits = fields.as_chunks::<7>().0.iter();
    Ok(commits
        .map(|[sha, unique, parents, description, author, time, refs]| Change {
            id: sha.to_string(),
            short: short(sha, unique.len()),
            unique: unique.len(),
            sha: sha.to_string(),
            parents: parents.split_ascii_whitespace().map(String::from).collect(),
            description: description.trim_end().to_string(),
            author: author.to_string(),
            when: crate::history::relative(now, time.parse().unwrap_or(now)),
            bookmarks: branches_in(refs),
            ..Change::default()
        })
        .collect())
}

/// The branches among a commit's refs, as `%D` lists them in full: local ones, and a remote's
/// where that is elsewhere than the local one of its name, or there is none.
fn branches_in(refs: &str) -> Vec<String> {
    let names = || refs.split(", ").map(|name| name.strip_prefix("HEAD -> ").unwrap_or(name));
    let local: Vec<&str> = names().filter_map(|name| name.strip_prefix("refs/heads/")).collect();
    let remote = names().filter_map(|name| name.strip_prefix("refs/remotes/")).filter(|name| {
        let branch = name.split_once('/').map_or(*name, |(_, branch)| branch);
        branch != "HEAD" && !local.contains(&branch)
    });
    local.iter().copied().chain(remote).map(String::from).collect()
}

/// The run of Git's commits from one to the files on disk.
pub async fn to_disk(root: &Path, from: &str, to: &str) -> Result<Changed> {
    let from = if from == UNCOMMITTED { to } else { from };
    if from == UNCOMMITTED {
        return Ok(Changed { from: from.into(), to: from.into(), on_disk: true, label: "Uncommitted changes".into() });
    }
    let from = git::resolve_commit(root, from).await?;
    // Amended or rebased since, it is another commit now, which Git can't tell.
    if git::git(root, &["merge-base", "--is-ancestor", &from, "HEAD"]).await.is_err() {
        return Err(format!("Commit {} is no longer on this branch. Choose where to start again.", &from[..SHORT]));
    }
    let label = format!("Commits {}–HEAD + uncommitted", &from[..SHORT]);
    Ok(Changed { label, from, to: UNCOMMITTED.into(), on_disk: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_branch_is_named_only_where_the_local_one_is_not() {
        assert_eq!(branches_in(""), Vec::<String>::new());
        assert_eq!(branches_in("HEAD -> refs/heads/main, refs/remotes/origin/main, refs/remotes/origin/HEAD"), ["main"]);
        assert_eq!(branches_in("refs/remotes/origin/a/b, refs/heads/b"), ["b", "origin/a/b"]);
        assert_eq!(branches_in("HEAD, refs/remotes/fork/a/b, refs/heads/a/b, refs/heads/c"), ["a/b", "c"]);
    }

    #[test]
    fn an_id_shows_seven_letters_or_as_many_as_name_it() {
        let id = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(short(id, 4), "0123456");
        assert_eq!(short(id, 9), "012345678");
    }
}
