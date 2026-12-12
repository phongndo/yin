//! Jujutsu repositories. Every one keeps its commits in a Git repository, which Yin reads as it
//! reads any other: beside the working copy when colocated (`.git`), else inside `.jj`, where Git
//! is pointed with `GIT_DIR` and `GIT_WORK_TREE` (`git_env`). Only what Git can't say is asked of
//! `jj`: which commit the working copy sits on, the changes and their bookmarks, and what a revset
//! names.
//!
//! A change is named by its change id, which it keeps as it is rewritten: an agent amends one all
//! the time, and its commit is then another. So a review holds the id, and each read finds the
//! commit it is now (`run_of`).
//!
//! Yin never writes to the repository, and a plain `jj` command snapshots the working copy into
//! a new operation first, even with `--at-op=@` alone. So `jj` is always run with
//! `--ignore-working-copy`, and with `--at-op=@`, without which divergent operations are merged
//! (another write). The files on disk are what is reviewed; the working-copy commit is only ever
//! read for its parent.
//!
//! Even so, jj rebuilds its commit index when it finds it missing, behind, or in an older format,
//! and writes the new one into the repository. So `jj` is pointed at a shadow of the workspace
//! instead (`Shadow`): every part of it a link to the real one, except the index, whose folders are
//! the shadow's own and only its files links. Whatever jj writes to the index lands there.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::git::{Result, Run, run};
use crate::protocol::{Change, ChangeName, Changes, Scope, Stack};
use crate::stack::{Changed, LISTED, Named, RECENT};

/// Where a Jujutsu workspace keeps its commits.
#[derive(Debug)]
pub struct Repo {
    /// The Git repository jj stores its commits in.
    pub git_dir: PathBuf,
    /// Whether that is the workspace's own `.git`, whose index jj keeps as the working copy's
    /// parent: Git then needs no pointing anywhere.
    pub colocated: bool,
    /// Where jj records its operations: any change to the repository adds one.
    op_heads: PathBuf,
    /// The repository itself (`.jj/repo`, or where a workspace's points).
    repo: PathBuf,
    /// The workspace's record of its working copy.
    working_copy: PathBuf,
}

impl Repo {
    /// Where anything done to the repository is written.
    pub fn folders(&self) -> [&Path; 3] {
        [&self.git_dir, &self.repo, &self.working_copy]
    }
}

/// Each root's repository, or that it is no Jujutsu one, found once.
static REPOS: Mutex<Option<HashMap<PathBuf, Option<Arc<Repo>>>>> = Mutex::new(None);

/// The Jujutsu repository whose workspace `root` is, if it is one.
pub fn of(root: &Path) -> Option<Arc<Repo>> {
    if let Some(found) = REPOS.lock().unwrap().as_ref().and_then(|repos| repos.get(root)) {
        return found.clone();
    }
    let found = read(root).map(Arc::new);
    REPOS.lock().unwrap().get_or_insert_default().insert(root.to_path_buf(), found.clone());
    found
}

/// A workspace's repository from its `.jj`: `repo` is the repository itself, or for a workspace
/// added beside another, a file with its path; the store's `git_target` names its Git repository.
fn read(root: &Path) -> Option<Repo> {
    let dot = root.join(".jj");
    let mut repo = dot.join("repo");
    if repo.is_file() {
        let target = std::fs::read_to_string(&repo).ok()?;
        repo = dot.join(target.trim_end_matches(['\r', '\n']));
    }
    let store = repo.join("store");
    // Other backends than Git's (Google's, a test one) have nothing Git can read.
    if std::fs::read_to_string(store.join("type")).ok()?.trim() != "git" {
        return None;
    }
    let target = std::fs::read_to_string(store.join("git_target")).ok()?;
    let git_dir = std::fs::canonicalize(store.join(target.trim_end_matches(['\r', '\n']))).ok()?;
    let colocated = std::fs::canonicalize(root.join(".git")).is_ok_and(|own| own == git_dir);
    let repo = std::fs::canonicalize(&repo).ok()?;
    let working_copy = std::fs::canonicalize(dot.join("working_copy")).ok()?;
    Some(Repo { git_dir, colocated, op_heads: repo.join("op_heads").join("heads"), repo, working_copy })
}

/// A workspace jj reads the repository through: under Yin's own state folder, one per
/// repository and kept between reviews, so its index links are made once.
struct Shadow {
    /// The operations it was last brought up to date for.
    operations: String,
    /// Whether a `jj` has read through it since: until one has, any may rebuild the index, and
    /// two rebuilding it at once fail, so they take turns.
    settled: bool,
}

/// Each root's shadow, brought up to date one caller at a time.
static SHADOWS: Mutex<Option<HashMap<PathBuf, Arc<tokio::sync::Mutex<Shadow>>>>> = Mutex::new(None);

/// Where `root`'s shadow workspace is: named for the root, in a folder only the user can open.
fn shadow_dir(root: &Path) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
    let name: String = digest[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    // In Yin's vault, which is in no repository, this one included.
    let vault = crate::vault::Vault::open(crate::vault::Kind::Jj, root)
        .map_err(|error| format!("Yin has no folder for its copy of jj's index: {error}"))?;
    Ok(vault.path().join(name))
}

/// The shadow of `root`'s workspace, brought up to date with the repository's index.
/// Its path, and while it is unsettled, the turn to read through it, which the caller holds until
/// its `jj` is done.
async fn shadow(root: &Path, repo: &Repo) -> Result<(PathBuf, Option<tokio::sync::OwnedMutexGuard<Shadow>>)> {
    let cell = SHADOWS
        .lock()
        .unwrap()
        .get_or_insert_default()
        .entry(root.to_path_buf())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(Shadow { operations: String::new(), settled: false })))
        .clone();
    let mut shadow = cell.lock_owned().await;
    let dir = shadow_dir(root)?;
    let operations = operations(repo);
    if shadow.operations != operations || operations.is_empty() {
        let (dir, real, working_copy) = (dir.clone(), repo.repo.clone(), repo.working_copy.clone());
        tokio::task::spawn_blocking(move || mirror(&dir, &real, &working_copy))
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("Yin could not prepare its copy of jj's index: {error}"))?;
        shadow.operations = operations;
        shadow.settled = false;
    }
    Ok((dir, (!shadow.settled).then_some(shadow)))
}

/// Makes `shadow` a workspace whose every part links to the real one's, but whose index folders
/// are its own: the real index's files are linked into them one by one, and any the repository no
/// longer has are let go. What jj wrote there itself is kept.
fn mirror(shadow: &Path, repo: &Path, working_copy: &Path) -> std::io::Result<()> {
    let into = shadow.join(".jj").join("repo");
    std::fs::create_dir_all(&into)?;
    link(&working_copy.to_path_buf(), &shadow.join(".jj").join("working_copy"))?;
    for entry in std::fs::read_dir(repo)? {
        let entry = entry?;
        let to = into.join(entry.file_name());
        if entry.file_name() == "index" {
            continue;
        }
        // A file of its own (an old `config.toml`, which jj may rewrite as it reads it) is copied,
        // so a rewrite lands here; folders are linked.
        if entry.file_type()?.is_file() {
            let bytes = std::fs::read(entry.path())?;
            if std::fs::read_link(&to).is_ok() || std::fs::read(&to).ok().as_ref() != Some(&bytes) {
                let _ = std::fs::remove_file(&to);
                std::fs::write(&to, bytes)?;
            }
        } else {
            link(&entry.path(), &to)?;
        }
    }
    let index = repo.join("index");
    if index.is_dir() {
        mirror_index(&index, &into.join("index"))?;
    }
    Ok(())
}

/// `at` as a link to `target`, replacing whatever else is there.
fn link(target: &PathBuf, at: &Path) -> std::io::Result<()> {
    match std::fs::read_link(at) {
        Ok(now) if &now == target => return Ok(()),
        Ok(_) => std::fs::remove_file(at)?,
        Err(_) if at.symlink_metadata().is_ok_and(|meta| meta.is_dir()) => std::fs::remove_dir_all(at)?,
        Err(_) if at.symlink_metadata().is_ok() => std::fs::remove_file(at)?,
        Err(_) => {}
    }
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, at);
    #[cfg(not(unix))]
    return Err(std::io::Error::other("Jujutsu repositories need macOS or Linux."));
}

fn mirror_index(real: &Path, shadow: &Path) -> std::io::Result<()> {
    // A folder of the shadow's own, never a link: through a link, jj would write to the real one.
    if shadow.symlink_metadata().is_ok_and(|meta| !meta.is_dir()) {
        std::fs::remove_file(shadow)?;
    }
    std::fs::create_dir_all(shadow)?;
    for entry in std::fs::read_dir(real)? {
        let entry = entry?;
        let (from, to) = (entry.path(), shadow.join(entry.file_name()));
        if entry.file_type()?.is_dir() {
            mirror_index(&from, &to)?;
        } else if to.symlink_metadata().is_err() {
            link(&from, &to)?;
        }
    }
    // Links to files the repository has let go of (after `jj util gc`) would only fail to load.
    for entry in std::fs::read_dir(shadow)? {
        let path = entry?.path();
        if std::fs::read_link(&path).is_ok() && !path.exists() {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// The workspace `directory` is in, if a Jujutsu one is nearer than any Git repository at `git`.
pub fn find_root(directory: &Path, git: Option<&Path>) -> Option<PathBuf> {
    let found = directory.ancestors().find(|dir| dir.join(".jj").is_dir())?;
    // A Git repository inside the workspace is the nearer one.
    if git.is_some_and(|git| git != found && git.starts_with(found)) {
        return None;
    }
    of(found).map(|_| found.to_path_buf())
}

/// Points Git at the repository of a workspace not colocated with it.
pub fn git_env(command: &mut std::process::Command, root: &Path) {
    if let Some(repo) = of(root).filter(|repo| !repo.colocated) {
        command.env("GIT_DIR", &repo.git_dir).env("GIT_WORK_TREE", root);
    }
}

/// What changes when anything is done to the repository: its current operations.
pub fn operations(repo: &Repo) -> String {
    let mut heads: Vec<String> = std::fs::read_dir(&repo.op_heads)
        .map(|entries| entries.filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().into_owned())).collect())
        .unwrap_or_default();
    heads.sort();
    heads.join(" ")
}

const DIVERGED: &str = "jj ran two operations at once; any jj command (such as `jj status`) merges them, then refresh.";

/// `jj` with `args`, at the current operation, through the shadow: nothing snapshotted, merged or
/// written to the repository.
async fn jj(root: &Path, args: &[&str]) -> Result<String> {
    // Two jj commands ran at once. Yin reads only what is settled, and merging them is a write;
    // even refusing to, jj touches the folder they are recorded in.
    let Some(repo) = of(root) else { return Err("Not a Jujutsu workspace.".into()) };
    let operation = operations(&repo);
    if operation.contains(' ') {
        return Err(DIVERGED.into());
    }
    let (shadow, mut turn) = shadow(root, &repo).await?;
    // The operation seen, by its id: `@` would look again, and finding two by then, jj tidies them.
    let at = if operation.is_empty() { "--at-op=@".to_string() } else { format!("--at-op={operation}") };
    let root_arg = format!("--repository={}", shadow.display());
    let mut all = vec!["--ignore-working-copy", at.as_str(), "--no-pager", "--color=never", root_arg.as_str()];
    all.extend(args);
    // Started in the shadow: jj reads some configuration from where it starts, and may rewrite it.
    let read = run("jj", &shadow, &all, Run::default()).await;
    if let (Ok(_), Some(turn)) = (&read, turn.as_mut()) {
        turn.settled = true;
    }
    read.map_err(|why| {
        // Its error line says what is wrong; before it may come warnings, and after it hints.
        let lines: Vec<&str> = why.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
        let error = lines.iter().find(|line| line.contains("rror:")).or(lines.first()).copied().unwrap_or("");
        if why.contains("more than one operation") {
            return DIVERGED.into();
        }
        error.split_once("rror: ").map_or(error, |(_, said)| said).to_string()
    })
}

/// `name` as a revset that is that name and nothing else: a bookmark named `release-` is not the
/// parents of `release`. A remote's bookmark is `"name"@"remote"`.
fn literal(name: &str) -> String {
    let quote = |text: &str| format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""));
    match name.rsplit_once('@') {
        Some((bookmark, remote)) if !bookmark.is_empty() && !remote.is_empty() => {
            format!("{}@{}", quote(bookmark), quote(remote))
        }
        _ => quote(name),
    }
}

/// The commit a name or a revset names, when it names exactly one: a bookmark (or tag, or id) by
/// that name first, so one listed in the picker is always itself, else the revset.
async fn commit(root: &Path, revset: &str) -> Result<String> {
    if let Ok(id) = one_commit(root, &literal(revset)).await {
        return Ok(id);
    }
    allowed(revset)?;
    one_commit(root, revset).await
}

/// Whether Yin asks jj for a revset as it was typed: only names and the operators between them
/// (`main@origin`, `@-`, `abc+`, `trunk()..@`). One that looks into commits' files (`files()`,
/// `diff_contains()`) may have jj write the trees it merges to answer.
fn allowed(revset: &str) -> Result<()> {
    let names = revset.replace("trunk()", "").replace("root()", "");
    if names.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_./@+-~:".contains(&byte)) {
        return Ok(());
    }
    Err("Yin takes a bookmark, a commit or change id, trunk() or root(), and a run of them (a::b, a..b), not other revsets."
        .into())
}

async fn one_commit(root: &Path, revset: &str) -> Result<String> {
    let revisions = format!("--revisions={revset}");
    let out = jj(root, &["log", "--no-graph", "--limit=2", &revisions, "--template=self.commit_id() ++ \"\\n\""]).await?;
    match out.lines().collect::<Vec<_>>()[..] {
        [id] => Ok(id.to_string()),
        [] => Err(format!("{revset} names no commit.")),
        _ => Err(format!("{revset} names more than one commit.")),
    }
}

/// jj's id of the root commit, which no Git repository has.
fn is_root(id: &str) -> bool {
    id.bytes().all(|byte| byte == b'0')
}

/// The working copy as jj last recorded it.
#[derive(Clone, Debug)]
pub struct WorkingCopy {
    /// The commit it sits on: its first parent (none on the root commit).
    pub head: Option<String>,
    /// A bookmark on it or its parent, else its change id.
    pub name: String,
    /// Its own commit, as last snapshotted: which files jj tracks in it.
    pub commit: String,
    /// It merges several parents, whose merged tree Git can't diff against.
    pub merge: bool,
    /// Its parents besides the first, for where a branch that merges them left its base.
    pub other_parents: Vec<String>,
    /// A parent holds conflicts, which jj stores in its tree as files of its own.
    pub conflicted: bool,
}

pub async fn working_copy(root: &Path) -> Result<WorkingCopy> {
    let template = concat!(
        r#"self.change_id().short(8) ++ "\0" ++ self.parents().map(|c| c.commit_id()).join(" ") ++ "\0" ++ "#,
        r#"self.local_bookmarks().map(|b| b.name()).join(" ") ++ "\0" ++ "#,
        r#"self.parents().map(|c| c.local_bookmarks().map(|b| b.name()).join(" ")).join(" ") ++ "\0" ++ "#,
        r#"self.commit_id() ++ "\0" ++ if(self.parents().any(|c| c.conflict()), "1", "0")"#,
    );
    let out = jj(root, &["log", "--no-graph", "--revisions=@", &format!("--template={template}")]).await?;
    let fields: Vec<&str> = out.split('\0').collect();
    let [change, parents, own, parents_own, commit, conflicted] = fields[..] else {
        return Err("jj said what Yin can't read about the working copy.".into());
    };
    let parents: Vec<&str> = parents.split(' ').filter(|id| !id.is_empty()).collect();
    let head = parents.first().filter(|id| !is_root(id)).map(|id| id.to_string());
    let name = own.split(' ').chain(parents_own.split(' ')).find(|name| !name.is_empty()).unwrap_or(change.trim());
    Ok(WorkingCopy {
        head,
        name: name.to_string(),
        commit: commit.trim().to_string(),
        merge: parents.len() > 1,
        other_parents: parents.iter().skip(1).filter(|id| !is_root(id)).map(|id| id.to_string()).collect(),
        conflicted: conflicted.trim() == "1",
    })
}

/// What is said of each change, its fields ended by a NUL, which none of them can hold. Whether a
/// merge is empty is left unsaid: an older jj merges its parents' trees to tell, and writes them.
const CHANGE: &str = concat!(
    r#"self.change_id() ++ "\0" ++ self.change_id().shortest(8).prefix() ++ "\0" ++ self.change_id().shortest(8).rest() ++ "\0" ++ "#,
    r#"self.commit_id() ++ "\0" ++ self.parents().map(|c| c.commit_id()).join(" ") ++ "\0" ++ "#,
    r#"self.description() ++ "\0" ++ self.author().name() ++ "\0" ++ self.committer().timestamp().format("%s") ++ "\0" ++ "#,
    r#"self.bookmarks().map(|b| if(b.remote(), if(b.remote() != "git", b.name() ++ "@" ++ b.remote()), b.name())).join(" ") ++ "\0" ++ "#,
    r#"if(self.current_working_copy(), "@") ++ if(self.immutable(), "i") ++ if(self.conflict(), "c") ++ "#,
    r#"if(self.divergent(), "d") ++ if(self.hidden(), "h") ++ if(self.parents().len() < 2, if(self.empty(), "e")) ++ "\0""#,
);
const FIELDS: usize = 10;

fn words(text: &str) -> Vec<String> {
    text.split(' ').filter(|word| !word.is_empty()).map(String::from).collect()
}

/// The changes `CHANGE` said, in jj's order: newest first, each before its parents.
fn changes_in(out: &str) -> Vec<Change> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    let fields: Vec<&str> = out.split('\0').collect();
    fields
        .as_chunks::<FIELDS>()
        .0
        .iter()
        .map(|[change, prefix, rest, sha, parents, description, author, time, bookmarks, flags]| {
            let is = |flag: char| flags.contains(flag);
            Change {
                // Its change id is no name for it when another commit has it too, or is the one seen.
                id: if is('d') || is('h') { sha } else { change }.to_string(),
                short: format!("{prefix}{rest}"),
                unique: prefix.len(),
                sha: sha.to_string(),
                parents: words(parents).into_iter().filter(|id| !is_root(id)).collect(),
                description: description.trim_end().to_string(),
                author: author.to_string(),
                when: crate::history::relative(now, time.parse().unwrap_or(now)),
                bookmarks: words(bookmarks),
                working_copy: is('@'),
                immutable: is('i'),
                conflict: is('c'),
                divergent: is('d'),
                // As last snapshotted, which the files on disk may be past.
                empty: is('e') && !is('@'),
            }
        })
        .collect()
}

/// The most read to find the changes a page lists.
const READ: usize = 500;

/// The changes a revset names, but for the root commit, as a graph of them is drawn. Only for
/// revsets of Yin's own making.
async fn changes(root: &Path, revset: &str) -> Result<Changes> {
    let revisions = format!("--revisions=({revset}) ~ root()");
    let limit = format!("--limit={}", READ + 1);
    let out = jj(root, &["log", "--no-graph", &limit, &revisions, &format!("--template={CHANGE}")]).await?;
    let mut changes = arranged(changes_in(&out));
    let more = changes.len() > LISTED;
    changes.truncate(LISTED);
    Ok(Changes { changes, more })
}

/// Changes in the order a graph of them reads best, as `jj log` draws one: each line on its own
/// down to where it meets another, the working copy's first, and no change before one made on it.
/// What may not be rewritten, which all of them are made on, comes after them in jj's order: what
/// joins those is mostly not listed, so only jj knows which is older.
fn arranged(changes: Vec<Change>) -> Vec<Change> {
    let (settled, changes): (Vec<Change>, Vec<Change>) = changes.into_iter().partition(|change| change.immutable);
    let at: HashMap<&str, usize> = changes.iter().enumerate().map(|(at, change)| (change.sha.as_str(), at)).collect();
    let parents: Vec<Vec<usize>> =
        changes.iter().map(|change| change.parents.iter().filter_map(|id| at.get(id.as_str()).copied()).collect()).collect();
    let mut waits = vec![0; changes.len()];
    for parent in parents.iter().flatten() {
        waits[*parent] += 1;
    }
    let mut heads: Vec<usize> = (0..changes.len()).filter(|at| waits[*at] == 0).collect();
    // The head whose line holds the working copy goes first.
    let holds = |head: usize| {
        let (mut seen, mut next) = (vec![false; changes.len()], vec![head]);
        while let Some(at) = next.pop() {
            if changes[at].working_copy {
                return true;
            }
            if !std::mem::replace(&mut seen[at], true) {
                next.extend(&parents[at]);
            }
        }
        false
    };
    if let Some(first) = heads.iter().position(|head| holds(*head)) {
        heads[..=first].rotate_right(1);
    }
    // Each is taken once all made on it are: a line stops where another joins it, which goes on.
    let mut next: Vec<usize> = heads.into_iter().rev().collect();
    let mut order = Vec::with_capacity(changes.len());
    while let Some(at) = next.pop() {
        order.push(at);
        for parent in parents[at].iter().rev() {
            waits[*parent] -= 1;
            if waits[*parent] == 0 {
                next.push(*parent);
            }
        }
    }
    let mut changes: Vec<Option<Change>> = changes.into_iter().map(Some).collect();
    order.into_iter().filter_map(|at| changes[at].take()).chain(settled).collect()
}

/// jj's log, as it is by default: the changes that may still be rewritten, what they are made on,
/// and the trunk. Not the user's own (`revsets.log`), which may look into files (see `allowed`).
pub async fn log(root: &Path) -> Result<Changes> {
    changes(root, "present(@) | ancestors(mutable(), 2) | present(trunk())").await
}

/// What the changes of these commits are called, by commit.
pub async fn names(root: &Path, commits: &[String]) -> Result<HashMap<String, Named>> {
    const NAME: &str = concat!(
        r#"self.commit_id() ++ "\0" ++ if(self.divergent() || self.hidden(), self.commit_id(), self.change_id()) ++ "\0" ++ "#,
        r#"self.change_id().shortest(8).prefix() ++ "\0" ++ self.change_id().shortest(8).rest() ++ "\0" ++ "#,
        r#"self.parents().map(|c| c.commit_id()).join(" ") ++ "\0" ++ "#,
        r#"self.bookmarks().map(|b| if(b.remote(), if(b.remote() != "git", b.name() ++ "@" ++ b.remote()), b.name())).join(" ") ++ "\0" ++ "#,
        r#"self.tags().map(|t| if(t.remote(), "", t.name())).join(" ") ++ "\n""#,
    );
    let named: Vec<String> = commits.iter().map(|id| format!("present({})", literal(id))).collect();
    if named.is_empty() {
        return Ok(HashMap::new());
    }
    let revisions = format!("--revisions={}", named.join(" | "));
    let out = jj(root, &["log", "--no-graph", &revisions, &format!("--template={NAME}")]).await?;
    let named = |line: &str| {
        let [commit, id, prefix, rest, parents, bookmarks, tags] = line.split('\0').collect::<Vec<_>>().try_into().ok()?;
        let change = ChangeName { id: String::from(id), short: format!("{prefix}{rest}"), unique: prefix.len() };
        let parents = words(parents).into_iter().filter(|id| !is_root(id)).collect();
        Some((String::from(commit), Named { change, parents, bookmarks: words(bookmarks), tags: words(tags) }))
    };
    Ok(out.lines().filter_map(named).collect())
}

/// The newest of the commits that may not be rewritten: the trunk, and what the log's changes are
/// made on. All they are made on may not be either.
pub async fn settled(root: &Path) -> Result<Vec<String>> {
    let revisions = "--revisions=heads(immutable() & (present(trunk()) | parents(mutable()) | present(@-))) ~ root()";
    let out = jj(root, &["log", "--no-graph", revisions, r#"--template=self.commit_id() ++ "\n""#]).await?;
    Ok(out.lines().map(String::from).collect())
}

/// The commit of a change whose id starts as typed, if that is what was typed: long enough to be
/// no word, of which many are spelled in the letters of change ids ("support").
pub async fn commit_named(root: &Path, typed: &str) -> Option<String> {
    let long = (6..=32).contains(&typed.len());
    if !long || !typed.bytes().all(|byte| matches!(byte, b'k'..=b'z')) {
        return None;
    }
    one_commit(root, &literal(typed)).await.ok()
}

/// The line of changes `around` is in (a change's id, the working copy without one): those since
/// `base`, up to the newest made on it. The working copy's own line when `around` is in it.
pub async fn stack(root: &Path, base: Option<String>, around: Option<&str>) -> Result<Stack> {
    let name = around.map_or_else(|| "@".to_string(), literal);
    let top = format!("coalesce({name}:: & @::, {name}::)");
    let since = match &base {
        Some(base) => Some(commit(root, base).await?),
        None => None,
    };
    let line = async {
        match &since {
            Some(since) if is_root(since) => changes(root, &format!("::{top}")).await,
            Some(since) => changes(root, &format!("{since}..{top}")).await,
            None => {
                let mut recent = changes(root, &format!("ancestors({top}, {RECENT})")).await?;
                recent.more |= recent.changes.len() > RECENT;
                recent.changes.truncate(RECENT);
                Ok(recent)
            }
        }
    };
    let around = async {
        match around {
            Some(around) => change(root, around).await.map(Some),
            None => Ok(None),
        }
    };
    let (changes, around) = tokio::try_join!(line, around)?;
    let apart = around.filter(|one| !changes.changes.iter().any(|listed| listed.sha == one.sha));
    Ok(Stack { base, changes, apart })
}

/// The one change an id names, or a bookmark or revset that names one.
async fn change(root: &Path, revset: &str) -> Result<Change> {
    let one = async |revset: &str| {
        let revisions = format!("--revisions={revset}");
        let out = jj(root, &["log", "--no-graph", "--limit=2", &revisions, &format!("--template={CHANGE}")]).await?;
        let mut found = changes_in(&out);
        match (found.pop(), found.pop()) {
            (Some(change), None) if is_root(&change.sha) => Err(format!("{revset} is the root commit, which has no changes.")),
            (Some(change), None) => Ok(change),
            (None, _) => Err(format!("{revset} names no change.")),
            _ => Err(format!("{revset} names more than one change.")),
        }
    };
    match one(&literal(revset)).await {
        Err(_) if !is_change_id(revset) => {
            allowed(revset)?;
            one(revset).await
        }
        // What becomes of a change under review, said plainly.
        Err(why) if why.contains("doesn't exist") => {
            Err(format!("Change {} is no longer here: it was abandoned, or squashed into another.", &revset[..8]))
        }
        Err(why) if why.contains("divergent") => {
            Err(format!("Change {} is now several commits (divergent): choose one of them.", &revset[..8]))
        }
        found => found,
    }
}

/// A whole change id, as a review under way names one: 32 of the letters k to z.
fn is_change_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|byte| matches!(byte, b'k'..=b'z'))
}

/// A change or a run of them, as typed: a name, or a revset of one line of changes (`a::b`,
/// `trunk()..@`). The working copy alone is the scope that follows it as it moves.
pub async fn scope(root: &Path, revset: &str) -> Result<Scope> {
    let (from, to) = match change(root, revset).await {
        Ok(one) => (one.clone(), one),
        Err(why) if !(revset.contains("..") || revset.contains("::")) => return Err(why),
        Err(_) => {
            allowed(revset)?;
            let (from, to) = (format!("roots({revset})"), format!("heads({revset})"));
            let end = async |end: String| match changes(root, &end).await?.changes.as_slice() {
                [one] => Ok(one.clone()),
                [] => Err(format!("{revset} names no changes.")),
                _ => Err(format!("{revset} is not one line of changes. Compare the whole of it with --base instead.")),
            };
            tokio::try_join!(end(from), end(to))?
        }
    };
    if from.working_copy && to.working_copy {
        return Ok(Scope::Uncommitted { base: None });
    }
    Ok(Scope::Changes { from: from.id, to: to.id, base: None })
}

/// What the changes from `from` to `to` are now, whichever way round they are named.
pub async fn run_of(root: &Path, from: &str, to: &str) -> Result<Changed> {
    let (mut from, mut to) = if from == to {
        let one = change(root, from).await?;
        (one.clone(), one)
    } else {
        tokio::try_join!(change(root, from), change(root, to))?
    };
    let label = |one: &Change| if one.divergent { one.sha[..8].to_string() } else { one.short.clone() };
    if from.sha != to.sha {
        let before =
            async |a: &Change, b: &Change| crate::git::git(root, &["merge-base", "--is-ancestor", &a.sha, &b.sha]).await.is_ok();
        if !before(&from, &to).await {
            if !before(&to, &from).await {
                return Err(format!("{} and {} are not in one line of changes.", label(&from), label(&to)));
            }
            std::mem::swap(&mut from, &mut to);
        }
    }
    let label =
        if from.sha == to.sha { format!("Change {}", label(&to)) } else { format!("Changes {}::{}", label(&from), label(&to)) };
    Ok(Changed { from: from.sha, to: to.sha, on_disk: to.working_copy, label })
}

/// Whether a commit holds conflicts, which jj stores in its tree as files of its own.
pub async fn is_conflicted(root: &Path, id: &str) -> bool {
    let revisions = format!("--revisions={}", literal(id));
    let out = jj(root, &["log", "--no-graph", &revisions, r#"--template=if(self.conflict(), "1", "0")"#]).await;
    out.is_ok_and(|out| out.trim() == "1")
}

/// The paths a sparse workspace keeps on disk, or none when it keeps them all.
pub async fn sparse(root: &Path) -> Result<Option<Vec<String>>> {
    let out = jj(root, &["sparse", "list"]).await?;
    let paths: Vec<String> =
        out.lines().map(|line| line.trim_end_matches('/').to_string()).filter(|line| !line.is_empty()).collect();
    Ok((!paths.iter().any(|path| path == ".")).then_some(paths))
}

/// The bookmark a change would land on: the requested revset, else `trunk()` by its bookmark's
/// name, else a local main, master or trunk; never the root commit, which no repository has.
pub async fn find_base(root: &Path, requested: Option<&str>) -> Result<Option<String>> {
    if let Some(requested) = requested {
        commit(root, requested).await.map_err(|why| format!("Base {requested} is not a commit here: {why}"))?;
        return Ok(Some(requested.to_string()));
    }
    let template = concat!(
        r#"self.commit_id() ++ "\0" ++ self.local_bookmarks().map(|b| b.name()).join(" ") ++ "\0" ++ "#,
        r#"self.remote_bookmarks().filter(|b| b.remote() != "git").map(|b| b.name() ++ "@" ++ b.remote()).join(" ")"#,
    );
    let out = jj(root, &["log", "--no-graph", "--revisions=trunk()", &format!("--template={template}")]).await?;
    let mut fields = out.split('\0');
    let (id, local, remote) = (fields.next().unwrap_or(""), fields.next().unwrap_or(""), fields.next().unwrap_or(""));
    // `trunk()` is only ever a remote's bookmark; a repository never pushed has a local one.
    if id.is_empty() || is_root(id) {
        for name in ["main", "master", "trunk"] {
            if one_commit(root, &format!("present({name})")).await.is_ok_and(|id| !is_root(&id)) {
                return Ok(Some(name.into()));
            }
        }
        return Ok(None);
    }
    let name = local.split(' ').chain(remote.split(' ')).find(|name| !name.is_empty());
    Ok(Some(name.map(String::from).unwrap_or_else(|| "trunk()".into())))
}

/// The commit a revset names, as its id. The root commit, which has no change, is none.
pub async fn commit_id(root: &Path, revset: &str) -> Result<String> {
    let id = commit(root, revset).await?;
    if is_root(&id) { Err(format!("{revset} is the root commit, which has no changes.")) } else { Ok(id) }
}

/// The commit a base names, for Git to find where the change branched off it; the root commit,
/// which no Git repository has, is the empty tree.
pub async fn base_commit(root: &Path, base: &str) -> Option<String> {
    let id = commit(root, base).await.ok()?;
    Some(if is_root(&id) { crate::git::EMPTY_TREE.to_string() } else { id })
}

/// Local and remote bookmarks, most recently committed first; Git's own refs of a colocated
/// repository (`@git`) are the same bookmarks again.
pub async fn bookmarks(root: &Path) -> Result<Vec<String>> {
    let template =
        r#"if(!self.remote() || self.remote() != "git", self.name() ++ if(self.remote(), "@" ++ self.remote()) ++ "\n")"#;
    let out =
        jj(root, &["bookmark", "list", "--all-remotes", "--sort=committer-date-", &format!("--template={template}")]).await?;
    let mut seen = std::collections::HashSet::new();
    Ok(out.lines().filter(|name| !name.is_empty() && seen.insert(name.to_string())).take(300).map(String::from).collect())
}

#[cfg(test)]
mod tests {
    use super::{Change, allowed, arranged, changes_in, literal};

    fn order(changes: &[(&str, &[&str])], working_copy: &str) -> String {
        let change = |(sha, parents): &(&str, &[&str])| Change {
            sha: sha.to_string(),
            parents: parents.iter().map(|id| id.to_string()).collect(),
            working_copy: *sha == working_copy,
            immutable: sha.starts_with(|letter: char| letter.is_uppercase()),
            ..Change::default()
        };
        arranged(changes.iter().map(change).collect()).iter().map(|change| change.sha.as_str()).collect()
    }

    #[test]
    fn a_graph_goes_a_line_at_a_time_the_working_copys_first() {
        // Two lines off `t`, made by turns: jj's own order has them by when they were made.
        let turns: &[(&str, &[&str])] = &[("b", &["y"]), ("a", &["x"]), ("y", &["t"]), ("x", &["t"]), ("t", &["gone"])];
        assert_eq!(order(turns, "a"), "axbyt");
        assert_eq!(order(turns, "y"), "byaxt");
        assert_eq!(order(turns, ""), "byaxt");
        // A merge's parents follow it in turn, and what both are made on comes once, after them.
        assert_eq!(order(&[("m", &["p", "q"]), ("q", &["t"]), ("p", &["t"]), ("t", &[])], "m"), "mpqt");
        // The trunk, gone on since the line left it (an uppercase letter is immutable here).
        assert_eq!(order(&[("T", &["gone"]), ("a", &["F"]), ("F", &["gone"])], "a"), "aTF");
    }

    #[test]
    fn a_change_is_read_field_by_field() {
        let root = "0".repeat(40);
        let fields =
            ["kkkk", "q", "pvuntsm", "abc", &format!("{root} def"), "one\n\ntwo\n", "Ada P", "1", "main x@origin", "@ce", ""];
        let [one] = &changes_in(&fields.join("\0"))[..] else { panic!("one change") };
        assert_eq!((one.id.as_str(), one.short.as_str(), one.unique), ("kkkk", "qpvuntsm", 1));
        assert_eq!((one.parents.join(" "), one.description.as_str()), ("def".into(), "one\n\ntwo"));
        assert_eq!(one.bookmarks, ["main", "x@origin"]);
        // What the working copy holds is on disk: jj's word that it is empty may be old.
        assert!(one.working_copy && one.conflict && !one.empty && !one.immutable);
        let divergent = changes_in(&["kkkk", "q", "", "abc", "", "", "", "1", "", "d", ""].join("\0"));
        assert_eq!(divergent[0].id, "abc");
    }

    #[test]
    fn only_names_and_what_joins_them_reach_jj() {
        for revset in ["main@origin", "@-", "abc::def", "trunk()..@", "a/b", "root()"] {
            assert!(allowed(revset).is_ok(), "{revset}");
        }
        for revset in ["files(a)", "diff_contains(x)", "a | b", "all()"] {
            assert!(allowed(revset).is_err(), "{revset}");
        }
    }

    #[test]
    fn a_name_is_only_itself() {
        assert_eq!(literal("release-"), r#""release-""#);
        assert_eq!(literal("main@origin"), r#""main"@"origin""#);
        assert_eq!(literal(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(literal("@"), r#""@""#);
    }
}
