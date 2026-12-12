//! Reads the change under review from Git. Yin never writes to the
//! repository: every command is read-only and runs without optional locks,
//! and untracked files are diffed through a throwaway copy of the index.

use std::collections::{HashMap, HashSet};
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::moment::Moment;
use crate::parts::{self, Patch};
use crate::protocol::Scope;
use crate::vault::{Kind, Vault};

/// The empty tree of a SHA-1 repository, which a diff starts from where no commit comes before
/// (an unborn branch, a root commit). Jujutsu and the forges name it so.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// The same in a SHA-256 repository.
const EMPTY_TREE_SHA256: &str = "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321";

/// Whether `id` is the empty tree, in either object format.
pub fn is_empty_tree(id: &str) -> bool {
    id == EMPTY_TREE || id == EMPTY_TREE_SHA256
}

/// The empty tree as this repository names it: an id of the other format is no object here.
pub async fn empty_tree(root: &Path) -> &'static str {
    match try_git(root, &["rev-parse", "--show-object-format"]).await.as_deref() {
        Some("sha256") => EMPTY_TREE_SHA256,
        _ => EMPTY_TREE,
    }
}
const LIMIT: usize = 64 * 1024 * 1024;
/// The most of one file read as text.
pub const TEXT_LIMIT: u64 = LIMIT as u64;
const DIFF_FLAGS: [&str; 4] = ["--no-ext-diff", "--no-textconv", "--no-color", "--find-renames"];
/// A hung git (a network filesystem, a credential prompt) must not hang the review.
const TIMEOUT: Duration = Duration::from_secs(60);

pub type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug)]
pub enum Ref {
    Worktree,
    Index,
    Commit(String),
}

/// One side of a changed file as the review read it, from Git's raw record of the change: its
/// path, its mode, and the id of its contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    pub path: String,
    pub mode: String,
    pub oid: String,
}

/// A changed file: the side it had before, and the side it has after. A side the page cannot name
/// (a path that is not UTF-8) is left out, so nothing is ever read for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub old: Option<Side>,
    pub new: Option<Side>,
}

#[derive(Clone, Debug)]
pub struct Review {
    pub repository: String,
    pub branch: String,
    pub scope: Scope,
    pub label: String,
    pub base: Option<String>,
    pub old: Ref,
    pub new: Ref,
    pub patch: Patch,
    /// Each changed file's sides, read with the patch; a pull request's come from GitHub and have none.
    pub changes: Option<Vec<Change>>,
    /// Read from GitHub or GitLab (a pull request, or commits this partial clone lacks the
    /// contents of): a file the repository can't give is asked of it too.
    pub remote: bool,
    /// Where a pull request was read from.
    pub forge: Option<crate::protocol::Forge>,
}

#[derive(Default)]
pub struct Run<'a> {
    pub allow_exit_1: bool,
    pub index: Index<'a>,
    pub stdin: Option<&'a [u8]>,
    /// The bytes to make room for at first. Room is no memory until it is filled, where what grows
    /// past its own is copied, and held twice meanwhile.
    pub room: usize,
}

/// The index a run of Git uses, and so what it may write.
#[derive(Clone, Copy, Default)]
pub enum Index<'a> {
    /// The repository's own, which is only read.
    #[default]
    Repository,
    /// A throwaway one, whose new objects go to its own folder, with the repository's in sight.
    Scratch(&'a Scratch),
    /// A throwaway one that sees only the objects written there. Git finding an object it writes
    /// among the repository's would touch it (or the pack holding it) to keep it from pruning.
    Isolated(&'a Scratch),
}

impl<'a> From<Option<&'a Scratch>> for Index<'a> {
    fn from(scratch: Option<&'a Scratch>) -> Self {
        scratch.map_or(Index::Repository, Index::Scratch)
    }
}

impl Index<'_> {
    fn writes(&self) -> Writes {
        match self {
            Index::Repository => Writes::Nothing,
            Index::Scratch(_) => Writes::Scratch,
            Index::Isolated(_) => Writes::Isolated,
        }
    }
}

/// What a command may write, as `refusal` judges it: its index's kind, without the index.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Writes {
    Nothing,
    /// A throwaway index, and objects in its own folder.
    Scratch,
    /// The same, seeing no object of the repository's: only then may Git add files.
    Isolated,
}

/// Git in `cwd`, read-only and never asking anything, whatever the user's configuration. Every
/// Git that Yin runs starts here, async or on a blocking thread.
pub fn git_command(cwd: &Path) -> std::process::Command {
    let mut command = std::process::Command::new("git");
    command.args([
        // Paths unquoted, and each diff written alike: a blank context line keeps its space, and
        // paths keep their a/ and b/.
        "-c",
        "core.quotepath=false",
        "-c",
        "diff.suppressBlankEmpty=false",
        "-c",
        "diff.noprefix=false",
        "-c",
        "diff.mnemonicPrefix=false",
        "-c",
        "diff.srcPrefix=a/",
        "-c",
        "diff.dstPrefix=b/",
        // A submodule as one line of the patch, which has a file of its own like any other change.
        "-c",
        "diff.submodule=short",
        // A search's matches as path, line and text, without a column between them.
        "-c",
        "grep.column=false",
        // An fsmonitor daemon would start, and write, inside the repository's Git folder.
        "-c",
        "core.fsmonitor=false",
        "-c",
        "log.showSignature=false",
    ]);
    // Git looks at a large repository's files from many threads, which wait on each other in macOS:
    // four times the CPU, and no sooner done.
    if cfg!(target_os = "macos") {
        command.args(["-c", "core.preloadIndex=false"]);
    }
    // Git LFS keeps each working tree file it is asked the id of (a diff, `hash-object --path`)
    // in the repository's own folder: it keeps them in Yin's instead.
    if let Some(storage) = lfs_storage() {
        command.arg("-c").arg(format!("lfs.storage={}", storage.display()));
    }
    // A partial clone fetches missing objects into the repository; Yin never does.
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("LC_ALL", "C")
        .current_dir(cwd);
    // Pathspecs as Git reads them by default, whatever the shell says: Yin's own use magic
    // (`:(exclude)`, `:(literal)`), and `--literal-pathspecs` refuses any other global setting.
    for name in ["GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS", "GIT_ICASE_PATHSPECS"] {
        command.env_remove(name);
    }
    crate::jj::git_env(&mut command, cwd);
    command
}

/// Why `program` with `args` could change the repository under review, or None when it only
/// reads it. Yin's promise is kept here, where every command starts, rather than by each caller:
/// a Git that writes may write only into a throwaway index (`scratch`), whose objects go to the
/// throwaway's own folder; a `jj` must leave the working copy alone; and the forges are only read.
pub fn refusal(program: &str, args: &[&str], writes: Writes) -> Option<String> {
    let scratch = writes != Writes::Nothing;
    // The options and words given, up to where only names follow; a search's text (after `-e`)
    // is no option, whatever it looks like.
    let mut given = Vec::new();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        match arg {
            "--" | "--end-of-options" => break,
            "-e" => _ = rest.next(),
            _ => given.push(arg),
        }
    }
    let mut words = given.iter().copied().filter(|arg| !arg.starts_with('-'));
    let command = words.next().unwrap_or("");
    let has = |flag: &str| given.contains(&flag);
    let reads = match program {
        "git" => {
            // `--output` writes a file wherever it says, whatever the command.
            !given.iter().any(|arg| arg.starts_with("--output"))
                && match command {
                    "cat-file" | "diff-tree" | "for-each-ref" | "grep" | "log" | "ls-files" | "ls-tree" | "merge-base"
                    | "rev-list" | "rev-parse" | "show" | "status" | "var" => true,
                    // A diff of the files on disk refreshes the index it reads and writes it back
                    // where files were touched but not changed, whatever `GIT_OPTIONAL_LOCKS` says.
                    // Through the repository's own, only one of the index or of two commits. Each
                    // word before `--` counts as a commit: give an option its value with `=`.
                    "diff" => {
                        scratch || has("--cached") || has("--staged") || (args.contains(&"--") && words.clone().count() >= 2)
                    }
                    // One name read; two would point the first at the second, `-d` deletes it.
                    "symbolic-ref" => words.clone().count() == 1 && !has("-d") && !has("--delete"),
                    "hash-object" => !has("-w"),
                    "branch" => has("--show-current") && words.clone().count() == 0,
                    "config" => {
                        given.iter().any(|arg| arg.starts_with("--get"))
                            && !given.iter().any(|arg| {
                                ["--add", "--unset", "--replace-all", "--rename-section", "--remove-section", "--edit"]
                                    .iter()
                                    .any(|write| arg.starts_with(write))
                            })
                    }
                    "remote" => given.iter().all(|arg| *arg == "remote" || *arg == "-v"),
                    // A throwaway index is written, never HEAD or the working tree: a reset by its
                    // paths alone (by commit, it moves HEAD), and a tree read without `-u`.
                    "reset" => {
                        scratch
                            && given.iter().any(|arg| arg.starts_with("--pathspec-from-file"))
                            && !["--hard", "--soft", "--merge", "--keep"].iter().any(|mode| has(mode))
                    }
                    "read-tree" => scratch && !has("-u"),
                    // Nor a shared index, cache or daemon beside the repository's own.
                    "update-index" => {
                        scratch
                            && !given.iter().any(|arg| {
                                ["--split-index", "--untracked-cache", "--fsmonitor", "--force-untracked-cache"]
                                    .iter()
                                    .any(|shared| arg.starts_with(shared))
                            })
                    }
                    // It writes the objects of what it adds: seen among the repository's, one would
                    // be touched there to keep it from pruning.
                    "add" => writes == Writes::Isolated,
                    _ => false,
                }
        }
        "jj" => {
            has("--ignore-working-copy") && matches!((command, words.next()), ("log", _) | ("sparse" | "bookmark", Some("list")))
        }
        "gh" | "glab" => {
            // A method named, or fields sent (which make it a POST), is a write on the forge;
            // only a GraphQL query, never a mutation, sends fields and reads.
            let method = given.iter().any(|arg| matches!(*arg, "-X" | "--method") || arg.starts_with("--method="));
            let fields = given.iter().any(|arg| matches!(*arg, "-f" | "-F" | "--field" | "--raw-field" | "--input"));
            // The operation is the `query` field; the other fields are its variables, data that may
            // say anything (a search for "mutation", say).
            // No operation in the document may be a mutation (or a subscription), whichever one
            // runs; nor may it be read from a file, which says anything.
            let query = has("graphql")
                && !args.iter().any(|arg| arg.starts_with("operationName="))
                && args.iter().find_map(|arg| arg.strip_prefix("query=")).is_some_and(|document| {
                    !document.starts_with('@')
                        && !document
                            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                            .any(|word| word == "mutation" || word == "subscription")
                });
            match (command, words.next()) {
                ("api", _) => !method && (!fields || query),
                ("repo", Some("view")) | ("pr", Some("view" | "list" | "diff")) | ("config", Some("path" | "get")) => true,
                _ => false,
            }
        }
        _ => false,
    };
    (!reads).then(|| format!("Yin does not run `{program} {}`: it could change the repository.", args.join(" ")))
}

/// Where Git LFS keeps what it is handed while Yin reviews: a folder of this process's own, only
/// its user's, out of the repository under review, made once that is known (`keep_lfs_out_of`)
/// and gone when Yin is (`forget_lfs_storage`).
static LFS_STORAGE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Gives Git LFS its folder for the review of `root`, before Git reads any file there. With none
/// to give, LFS would keep what it is handed in the repository: the review does not start.
pub fn keep_lfs_out_of(root: &Path) -> Result<()> {
    if LFS_STORAGE.get().is_none() {
        let folder = Vault::open(Kind::Temporary, root)
            .and_then(|vault| vault.folder("yin-lfs-"))
            .map_err(|error| format!("Yin has no folder of its own to read the review in, out of the repository: {error}"))?;
        let _ = LFS_STORAGE.set(folder);
    }
    Ok(())
}

fn lfs_storage() -> Option<&'static Path> {
    LFS_STORAGE.get().map(PathBuf::as_path)
}

/// Removes what Git LFS kept for this process, once nothing will run Git again.
pub fn forget_lfs_storage() {
    if let Some(storage) = LFS_STORAGE.get() {
        let _ = std::fs::remove_dir_all(storage);
    }
}

/// `program` with `args`, read-only and never asking anything, its output piped.
fn command(program: &str, cwd: &Path, args: &[&str], options: &Run<'_>) -> Result<Command> {
    if let Some(why) = refusal(program, args, options.index.writes()) {
        return Err(why);
    }
    let mut command = if program == "git" {
        git_command(cwd)
    } else {
        let mut command = std::process::Command::new(program);
        command
            .env("GH_PROMPT_DISABLED", "1")
            .env("NO_PROMPT", "1")
            .env("GLAB_NO_PROMPT", "1")
            .env("GLAB_CHECK_UPDATE", "false")
            .env("NO_COLOR", "1")
            // `gh` runs Git itself.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .current_dir(cwd);
        // `gh` finds the repository's remotes through Git too; `glab` is run outside it (gitlab.rs).
        if program != "jj" {
            crate::jj::git_env(&mut command, cwd);
        }
        command
    };
    if let Index::Scratch(scratch) | Index::Isolated(scratch) = options.index {
        command
            .args(["-c", "core.splitIndex=false"])
            .env("GIT_INDEX_FILE", scratch.dir.0.join("index"))
            .env("GIT_OBJECT_DIRECTORY", scratch.dir.0.join("objects"));
        if matches!(options.index, Index::Isolated(_)) {
            command.env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES");
        } else {
            command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &scratch.places.alternates);
        }
    }
    command.args(args).stdin(if options.stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut command = Command::from(command);
    command.stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    Ok(command)
}

fn spawn(program: &str, mut command: Command) -> Result<tokio::process::Child> {
    command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound { format!("{program} is not installed.") } else { error.to_string() }
    })
}

/// The command a run names in its messages: its first word that is no option.
fn subcommand<'a>(args: &[&'a str]) -> &'a str {
    args.iter().find(|arg| !arg.starts_with('-')).copied().unwrap_or("")
}

/// What `program` writes, as text: a file Git takes for text need not be UTF-8 (Latin-1, or a
/// damaged image without a NUL), so its bad bytes read as U+FFFD rather than failing the review.
/// Read whole: a listing of a large repository (`ls-tree -r`, `status`) may be far larger than any
/// one file; reads that must be bounded use `run_bytes`.
pub async fn run(program: &str, cwd: &Path, args: &[&str], options: Run<'_>) -> Result<String> {
    run_bytes(program, cwd, args, options, u64::MAX).await.map(lossy)
}

/// The most of a file the page may preview as an image.
pub const MEDIA_LIMIT: u64 = 32 * 1024 * 1024;
pub const TOO_LARGE: &str = "This file is too large to preview.";

/// What `program` writes, as bytes, refused once it is over `limit`: it is
/// stopped there rather than read to the end.
pub async fn run_bytes(program: &str, cwd: &Path, args: &[&str], options: Run<'_>, limit: u64) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut child = spawn(program, command(program, cwd, args, &options)?)?;
    let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(format!("{program} has no output."));
    };
    if let (Some(input), Some(mut pipe)) = (options.stdin, child.stdin.take()) {
        let input = input.to_vec();
        tokio::spawn(async move {
            let _ = pipe.write_all(&input).await;
        });
    }
    // On its own, so stdout is never waited on while the child waits to write here. Only its start
    // is kept; the rest is read and dropped.
    let said = tokio::spawn(async move {
        let mut said = Vec::new();
        let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut said).await;
        let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        said
    });
    let read = async {
        let mut out = Vec::with_capacity(options.room);
        stdout.take(limit.saturating_add(1)).read_to_end(&mut out).await.map_err(|error| error.to_string())?;
        if out.len() as u64 > limit {
            return Err(TOO_LARGE.to_string()); // Dropping the child stops it.
        }
        let status = child.wait().await.map_err(|error| error.to_string())?;
        if status.success() || (options.allow_exit_1 && status.code() == Some(1)) {
            return Ok(out);
        }
        let said = said.await.unwrap_or_default();
        let said = String::from_utf8_lossy(&said).trim().to_string();
        Err(if said.is_empty() { format!("{program} {} failed.", subcommand(args)) } else { said })
    };
    tokio::time::timeout(TIMEOUT, read).await.map_err(|_| format!("{program} {} timed out.", subcommand(args)))?
}

pub async fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    run("git", cwd, args, Run::default()).await
}

async fn try_git(cwd: &Path, args: &[&str]) -> Option<String> {
    git(cwd, args).await.ok().map(|out| out.strip_suffix('\n').unwrap_or(&out).to_string()).filter(|out| !out.is_empty())
}

pub async fn find_root(directory: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(directory).unwrap_or_else(|_| directory.to_path_buf());
    let git = try_git(&absolute, &["rev-parse", "--show-toplevel"]).await.map(PathBuf::from);
    // A Jujutsu workspace not colocated with Git is no Git repository of its own.
    let canonical = std::fs::canonicalize(&absolute).unwrap_or_else(|_| absolute.clone());
    if let Some(root) = crate::jj::find_root(&canonical, git.as_deref()) {
        return Ok(root);
    }
    git.ok_or_else(|| {
        format!(
            "{} is not inside a Git or Jujutsu repository. Pass the repository to review: yin review <directory>",
            absolute.display()
        )
    })
}

/// Where a branch leaves its base.
enum Since {
    /// The commit the review starts from.
    Commit(String),
    /// They share no history: the branch is no change of the base's.
    Unrelated,
    /// The base names no commit Git can read (jj could not say which, say).
    Unreadable,
    /// Git could not tell (it failed, or ran out of time): nothing is known, which is no answer.
    Failed(String),
}

/// Where the branch at `head` leaves `base`: a jj name read as jj resolves it, and a working copy
/// that merges several branches taken from where any of them left it.
async fn since_base(root: &Path, base: &str, head: &str, copy: Option<&crate::jj::WorkingCopy>) -> Since {
    // jj names a base by a revset, which Git can't read; one Git found when jj could not
    // (colocated) is Git's own name.
    let commit = match copy {
        Some(_) => crate::jj::base_commit(root, base).await.unwrap_or_else(|| base.to_string()),
        None => base.to_string(),
    };
    // The root commit's tree is empty: everything since it is everything.
    if is_empty_tree(&commit) {
        return Since::Commit(empty_tree(root).await.to_string());
    }
    let mut args = vec!["merge-base", commit.as_str(), head];
    if let Some(copy) = copy {
        args.extend(copy.other_parents.iter().map(String::as_str));
    }
    match answer(root, &args).await {
        Ok(out) if out.trim().is_empty() => Since::Unrelated,
        Ok(out) => Since::Commit(out.trim().to_string()),
        // It says no more than that it failed: the base may be no commit Git can read.
        Err(why) => match is_commit(root, &commit).await {
            Ok(false) => Since::Unreadable,
            Ok(true) => Since::Failed(why),
            Err(why) => Since::Failed(why),
        },
    }
}

/// Git asked a yes-or-no question: these exit 1, and say nothing, for "no". Anything else that
/// fails is a failure, not an answer.
async fn answer(root: &Path, args: &[&str]) -> Result<String> {
    run("git", root, args, Run { allow_exit_1: true, ..Run::default() }).await
}

/// Whether `reference` names a commit; an error when Git could not tell.
async fn is_commit(root: &Path, reference: &str) -> Result<bool> {
    let verify = format!("{reference}^{{commit}}");
    Ok(!answer(root, &["rev-parse", "--verify", "--quiet", "--end-of-options", &verify]).await?.trim().is_empty())
}

/// What a name may be asked before it is known to be the base's: its commit, HEAD's, and the one
/// commit where HEAD leaves it.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub commit: String,
    pub head: String,
    pub left: String,
}

/// Asks all that of `name` at once. None where Git can't say, or there is more to say (they share
/// no history, or parted more than once), and in a Jujutsu workspace, whose names are its own.
pub async fn named(root: &Path, name: &str) -> Option<Named> {
    let plain = |char: char| char.is_alphanumeric() || "-_./".contains(char);
    if name.starts_with('-') || name.contains("..") || !name.chars().all(plain) || crate::jj::of(root).is_some() {
        return None;
    }
    let said = git(root, &["rev-parse", &format!("{name}^{{commit}}"), &format!("{name}...HEAD")]).await.ok()?;
    let [commit, head, same, left] = said.lines().collect::<Vec<_>>()[..] else { return None };
    let left = left.strip_prefix('^')?;
    let ids = [commit, head, left].iter().all(|id| id.len() >= 40 && id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    (ids && same == commit).then(|| Named { commit: commit.into(), head: head.into(), left: left.into() })
}

/// The base `find_base` most likely names, by the branches `refs` read.
pub fn likely_base(refs: &str) -> Option<String> {
    let listed = |name: &str| refs.lines().any(|line| line.split_once(' ').is_some() && line.ends_with(&format!(" {name}")));
    let remote = refs.lines().find_map(|line| line.strip_suffix(" refs/remotes/origin/HEAD")?.split_once("refs/remotes/origin/"));
    let candidates = remote.map(|(_, name)| [name.to_string(), format!("origin/{name}")]);
    let usual = ["main", "master", "origin/main", "origin/master"].map(String::from);
    candidates
        .into_iter()
        .flatten()
        .chain(usual)
        .find(|name| ["refs/heads/", "refs/remotes/"].iter().any(|kind| listed(&format!("{kind}{name}"))))
}

/// What a review of the branch compares it with.
#[derive(Debug, Default, PartialEq)]
pub struct Compared {
    /// The base by name: none when there is none, or only a guess the branch has nothing in
    /// common with.
    pub base: Option<String>,
    /// The commit the diff starts from; none for the branch's own head.
    pub from: Option<String>,
}

/// What the branch at `head` is compared with: decided here alone, for the review and for the
/// picker (`/api/scopes`) alike, so the picker never offers a base the review leaves out or
/// refuses. `found` is the base `find_base` named. A base asked for that can't be compared is an
/// error; a guessed one is left out; a failure to tell is an error either way.
pub async fn compare(moment: &Moment, requested: Option<&str>, found: Result<Option<String>>, head: &Head) -> Result<Compared> {
    let root = moment.root();
    // An unborn branch has no base.
    let Some(commit) = &head.commit else { return Ok(Compared::default()) };
    // A colocated workspace read through Git (it moved since jj looked) takes Git's base.
    let name = if head.jj.is_none() && crate::jj::of(root).is_some() { git_find_base(moment, requested).await } else { found };
    let Some(name) = name? else { return Ok(Compared::default()) };
    if head.jj.is_none()
        && let Some(named) = moment.named(&name).await.filter(|named| named.head == *commit)
    {
        return Ok(Compared { base: Some(name), from: Some(named.left) });
    }
    match since_base(root, &name, commit, head.jj.as_ref()).await {
        Since::Commit(from) => Ok(Compared { base: Some(name), from: Some(from) }),
        Since::Failed(why) => Err(format!("Yin could not compare {} with {name}: {why}", head.name)),
        // Only guessed: it is left out, and the label says so.
        Since::Unrelated | Since::Unreadable if requested.is_none() => Ok(Compared::default()),
        // No commit both come from: the branch is no change of the base's, and shown against it,
        // the working tree's changes would pass for the branch's.
        Since::Unrelated => {
            let shallow = try_git(root, &["rev-parse", "--is-shallow-repository"]).await;
            let why = if shallow.as_deref() == Some("true") {
                "this shallow clone may lack the commit both come from"
            } else {
                "they share no history"
            };
            Err(format!("{} can't be compared with {name}: {why}.", head.name))
        }
        Since::Unreadable => Err(format!("{name} names no commit Git can read here.")),
    }
}

/// The branch a pull request would target: the requested one, else the remote's default, else main/master.
pub async fn find_base(moment: &Moment, requested: Option<&str>) -> Result<Option<String>> {
    let root = moment.root();
    // Colocated, Git can say when jj can't (it isn't installed, or ran two operations at once).
    if let Some(repo) = crate::jj::of(root) {
        match crate::jj::find_base(root, requested).await {
            Err(_) if repo.colocated => {}
            found => return found,
        }
    }
    git_find_base(moment, requested).await
}

/// The base as Git names it.
async fn git_find_base(moment: &Moment, requested: Option<&str>) -> Result<Option<String>> {
    let root = moment.root();
    let is_commit = async |name: &str| Ok::<_, String>(moment.named(name).await.is_some() || is_commit(root, name).await?);
    if let Some(requested) = requested {
        if !is_commit(requested).await? {
            return Err(format!("Base {requested} is not a commit in this repository."));
        }
        return Ok(Some(requested.to_string()));
    }
    let remote_head = try_git(root, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]).await;
    let mut candidates: Vec<String> = Vec::new();
    if let Some(head) = &remote_head {
        candidates.push(head.trim_start_matches("origin/").to_string());
        candidates.push(head.clone());
    }
    candidates.extend(["main", "master", "origin/main", "origin/master"].map(String::from));
    for candidate in candidates {
        if is_commit(&candidate).await? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

/// A temporary directory removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    /// Out of `root`, the repository it is for, and its own user's alone: an index names every
    /// path and blob of the repository.
    fn new(root: &Path, prefix: &str) -> Result<TempDir> {
        let vault =
            Vault::open(Kind::Temporary, root).map_err(|error| format!("Yin has no folder to read the review in: {error}"))?;
        vault.folder(prefix).map(TempDir).map_err(|error| error.to_string())
    }

    #[cfg(test)]
    fn for_test(prefix: &str) -> TempDir {
        let path = std::env::temp_dir().join(format!("{prefix}{}", crate::random_token(12)));
        std::fs::create_dir(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Where a repository keeps its index and its objects, as Git says it once for this process.
struct Places {
    index: PathBuf,
    /// The Git folder that every worktree of the repository shares.
    common: PathBuf,
    /// As `GIT_ALTERNATE_OBJECT_DIRECTORIES` names them, with those the environment does.
    alternates: String,
}

static PLACES: std::sync::Mutex<Option<HashMap<PathBuf, std::sync::Arc<Places>>>> = std::sync::Mutex::new(None);

async fn places(root: &Path) -> Result<std::sync::Arc<Places>> {
    let known = PLACES.lock().unwrap().as_ref().and_then(|places| places.get(root)).cloned();
    // Its Git folder moved away since: it is asked again.
    if let Some(known) = known.filter(|places| places.index.parent().is_some_and(Path::is_dir)) {
        return Ok(known);
    }
    const ASKED: [&[&str]; 3] = [&["--git-path", "index"], &["--git-path", "objects"], &["--git-common-dir"]];
    let ask =
        async |asked: &[&[&str]]| git(root, &[&["rev-parse", "--path-format=absolute"], &asked.concat()[..]].concat()).await;
    let said = ask(&ASKED).await?;
    let [index, objects, common] = match said.lines().collect::<Vec<_>>()[..] {
        [index, objects, common] => [index, objects, common].map(String::from),
        // A path holds a newline, so three in one answer can't be told apart: one at a time.
        _ => {
            let (index, objects, common) = tokio::join!(ask(&ASKED[..1]), ask(&ASKED[1..2]), ask(&ASKED[2..]));
            [index?, objects?, common?].map(|path| path.trim_end_matches('\n').to_string())
        }
    };
    // Quoted, or a colon in the path would end it.
    let mut alternates = format!("\"{}\"", objects.replace('\\', r"\\").replace('"', "\\\""));
    if let Ok(outer) = std::env::var("GIT_ALTERNATE_OBJECT_DIRECTORIES") {
        alternates += &format!("{}{outer}", if cfg!(windows) { ';' } else { ':' });
    }
    let found = std::sync::Arc::new(Places { index: index.into(), common: common.into(), alternates });
    PLACES.lock().unwrap().get_or_insert_default().insert(root.to_path_buf(), found.clone());
    Ok(found)
}

/// Every folder where what a look at the repository finds is kept: its files, and what Git and
/// Jujutsu record of them, which a worktree or a workspace keeps elsewhere.
pub async fn folders(root: &Path) -> Vec<PathBuf> {
    let mut folders = vec![root.to_path_buf()];
    if let Ok(places) = places(root).await {
        folders.extend(places.index.parent().map(Path::to_path_buf));
        folders.push(places.common.clone());
    }
    folders.extend(crate::jj::of(root).iter().flat_map(|repo| repo.folders().map(Path::to_path_buf)));
    // One inside another is watched with it.
    let mut folders: Vec<PathBuf> =
        folders.iter().map(|folder| folder.canonicalize().unwrap_or_else(|_| folder.clone())).collect();
    folders.sort();
    folders.dedup_by(|inner, outer| inner.starts_with(&*outer));
    folders
}

/// Finds out what a read of the files on disk will need to know, while it waits on something else.
pub async fn prepare(root: &Path) {
    let _ = places(root).await;
}

/// Where Git writes for a diff of the working tree: an index and objects outside
/// the repository, which it only reads. Even intent-to-add writes an object.
pub struct Scratch {
    dir: TempDir,
    places: std::sync::Arc<Places>,
}

/// Copies an index, with when it was written: Git takes a file changed since for changed, and looks
/// into one changed at that very moment, which a later time would have it take for unchanged. The
/// standard library's copy keeps no time on Linux; and has macOS clone the file, which it then
/// tells of as a change in the repository, to Yin's own watch too (changes.rs).
///
/// With what is known to have `changed`, the copy of a large one says that nothing else did (index.rs).
pub fn copy_index(from: &Path, to: &Path, changed: Option<Changed>) -> std::io::Result<()> {
    // First, so where there is none, none is made.
    let mut from = std::fs::File::open(from)?;
    let about = from.metadata()?;
    let mut to = std::fs::File::create(to)?;
    let marked = changed.filter(|_| about.len() >= LARGE_INDEX).is_some_and(|Changed { paths, id }| {
        let changed = paths.split(|byte| *byte == 0).collect();
        let mut from = std::io::BufReader::with_capacity(COPIED, &from);
        let mut to = std::io::BufWriter::with_capacity(COPIED, &to);
        crate::index::copy_marked(&mut from, &mut to, about.len(), &changed, id).and_then(|()| to.flush()).is_ok()
    });
    if !marked {
        // From the start again, over what was written of one that turned out to be another kind.
        from.rewind()?;
        to.rewind()?;
        to.set_len(0)?;
        let mut to = std::io::BufWriter::with_capacity(COPIED, &to);
        std::io::copy(&mut from, &mut to)?;
        to.flush()?;
    }
    to.set_modified(about.modified()?)
}

/// How much of an index is read at a time.
const COPIED: usize = 256 * 1024;

/// The tracked files a look found changed, each path ended by a NUL, and how many bytes an id has.
pub struct Changed {
    paths: Vec<u8>,
    id: usize,
}

impl Scratch {
    /// A copy of the repository's index; or for a Jujutsu workspace with none of its own, one read
    /// from `head`, the commit its working copy sits on. `changed` is what a look just found.
    async fn new(root: &Path, head: Option<&str>, changed: Option<Changed>) -> Result<Scratch> {
        let places = places(root).await?;
        let dir = TempDir::new(root, "yin-index-")?;
        std::fs::create_dir(dir.0.join("objects")).map_err(|error| error.to_string())?;
        let own_index = crate::jj::of(root).is_none_or(|repo| repo.colocated);
        if own_index {
            // An unborn repository has no index yet. A large one takes a while: off the server's thread.
            let (from, to) = (places.index.clone(), dir.0.join("index"));
            let _ = tokio::task::spawn_blocking(move || copy_index(&from, &to, changed)).await;
        }
        let scratch = Scratch { dir, places };
        if let (false, Some(head)) = (own_index, head) {
            run("git", root, &["read-tree", "--end-of-options", head], Run { index: Index::Scratch(&scratch), ..Run::default() })
                .await?;
        }
        Ok(scratch)
    }
}

/// A throwaway index with untracked files added as intent-to-add, so a diff of
/// the working tree shows them as new, and a file removed from the index but
/// present on disk shows once, as changed. One even with nothing to add: a diff of the files on
/// disk refreshes its index, and would write the repository's own back. In a
/// Jujutsu workspace, `copy` is its working copy. `status` says what is untracked, where the
/// repository was just looked at; it is asked of Git otherwise.
async fn worktree_index(
    root: &Path,
    head: Option<&str>,
    copy: Option<&crate::jj::WorkingCopy>,
    status: Option<&Status>,
) -> Result<Scratch> {
    let changed = status.filter(|_| copy.is_none()).and_then(Status::changed);
    let prepared = Scratch::new(root, head, changed).await?;
    if let Some(copy) = copy {
        leave_out_of_sparse(root, &prepared, copy).await?;
    }
    // One of them gone since the look may fail the rest: they are asked for anew.
    if let Some(status) = status
        && add_untracked(root, &prepared, &status.untracked, status.empty_file()).await.is_ok()
    {
        return Ok(prepared);
    }
    // As bytes, exactly: a path that is not UTF-8 must reach `git add` as Git wrote it, and one
    // like `:x` as a path, not pathspec magic. Git keeps out of its own folder, but not jj's.
    let mut args = vec!["ls-files", "--others", "--exclude-standard", "-z"];
    if crate::jj::of(root).is_some() {
        args.push("--exclude=/.jj/");
    }
    let untracked =
        run_bytes("git", root, &args, Run { index: Index::Scratch(&prepared), ..Run::default() }, LIMIT as u64).await?;
    add_untracked(root, &prepared, &untracked, None).await?;
    if let Some(copy) = copy {
        add_tracked_but_ignored(root, &prepared, head, copy, &untracked).await?;
    }
    Ok(prepared)
}

/// Adds untracked paths, each ended by a NUL, to a throwaway index, so a diff of the files on disk
/// has them as new: as `git add --intent-to-add` does, whose entries are empty files too.
async fn add_untracked(root: &Path, scratch: &Scratch, untracked: &[u8], empty: Option<&str>) -> Result<()> {
    if untracked.is_empty() {
        return Ok(());
    }
    let paths = || untracked.split(|byte| *byte == 0).filter(|path| !path.is_empty());
    // Written as they are, in one pass. `add` matches each path with every other in the index,
    // which takes far longer in a large one; but only it can tell what a repository within this one
    // (a path that ends in a slash) is here.
    if let Some(empty) = empty
        && paths().all(|path| path.last() != Some(&b'/'))
    {
        // The mode is read from disk, as the contents are.
        let entry = format!("100644 {empty}\t");
        let entries: Vec<u8> = paths().flat_map(|path| [entry.as_bytes(), path, b"\0"]).flatten().copied().collect();
        let args = ["update-index", "-z", "--index-info"];
        let run = run("git", root, &args, Run { index: Index::Scratch(scratch), stdin: Some(&entries), ..Run::default() });
        return run.await.map(|_| ());
    }
    // It writes the empty file's object. Were the repository's objects in sight, Git would find
    // that one there instead and touch it (or the pack holding it) to keep it from pruning.
    let args = ["--literal-pathspecs", "add", "--intent-to-add", "--pathspec-from-file=-", "--pathspec-file-nul"];
    run("git", root, &args, Run { index: Index::Isolated(scratch), stdin: Some(untracked), ..Run::default() }).await.map(|_| ())
}

/// In a sparse Jujutsu workspace, the files it keeps off disk are as the working copy last
/// recorded them (a change made before they left disk is kept), and marked as left out of the
/// working tree, so they are not taken for deleted.
async fn leave_out_of_sparse(root: &Path, scratch: &Scratch, copy: &crate::jj::WorkingCopy) -> Result<()> {
    let Some(kept) = crate::jj::sparse(root).await? else { return Ok(()) };
    let scratch = Some(scratch);
    let kept_in = |path: &[u8]| {
        kept.iter().any(|kept| {
            let kept = kept.as_bytes();
            path.starts_with(kept) && (path.len() == kept.len() || path[kept.len()] == b'/')
        })
    };
    // Every path off disk, in the working copy or its parent, taken as the working copy has it.
    let recorded = ["ls-tree", "-r", "-z", "--name-only", "--full-tree", "--end-of-options", copy.commit.as_str()];
    let (recorded, indexed) = tokio::join!(
        run_bytes("git", root, &recorded, Run::default(), LIMIT as u64),
        run_bytes("git", root, &["ls-files", "-z"], Run { index: scratch.into(), ..Run::default() }, LIMIT as u64),
    );
    let (recorded, indexed) = (recorded?, indexed?);
    let mut off: Vec<&[u8]> = recorded.split(|byte| *byte == 0).chain(indexed.split(|byte| *byte == 0)).collect();
    off.retain(|path| !path.is_empty() && !kept_in(path));
    off.sort();
    off.dedup();
    if off.is_empty() {
        return Ok(());
    }
    let paths: Vec<u8> = off.iter().flat_map(|path| path.iter().copied().chain([0])).collect();
    let reset = ["--literal-pathspecs", "reset", "-q", copy.commit.as_str(), "--pathspec-from-file=-", "--pathspec-file-nul"];
    run("git", root, &reset, Run { index: scratch.into(), stdin: Some(&paths), ..Run::default() }).await?;
    let listed =
        run_bytes("git", root, &["ls-files", "-z"], Run { index: scratch.into(), ..Run::default() }, LIMIT as u64).await?;
    let mut away = Vec::new();
    for path in listed.split(|byte| *byte == 0).filter(|path| !path.is_empty() && !kept_in(path)) {
        away.extend_from_slice(path);
        away.push(0);
    }
    if away.is_empty() {
        return Ok(());
    }
    let args = ["update-index", "-z", "--skip-worktree", "--stdin"];
    run("git", root, &args, Run { index: scratch.into(), stdin: Some(&away), ..Run::default() }).await.map(|_| ())
}

/// Files jj tracks in the working copy though `.gitignore` matches them (`jj file track
/// --include-ignored`): new since its parent, Git would leave them out as ignored.
async fn add_tracked_but_ignored(
    root: &Path,
    scratch: &Scratch,
    head: Option<&str>,
    copy: &crate::jj::WorkingCopy,
    untracked: &[u8],
) -> Result<()> {
    let from = match head {
        Some(head) => head,
        None => empty_tree(root).await,
    };
    let args = ["diff", "--name-only", "-z", "--no-renames", "--diff-filter=A", from, copy.commit.as_str(), "--"];
    let added = run_bytes("git", root, &args, Run::default(), LIMIT as u64).await?;
    let untracked: HashSet<&[u8]> = untracked.split(|byte| *byte == 0).collect();
    let mut wanted = Vec::new();
    for path in added.split(|byte| *byte == 0).filter(|path| !path.is_empty() && !untracked.contains(path)) {
        // Only those still on disk; a path that is not UTF-8 is left out.
        // A folder now where the file was would be added whole, ignored files and all.
        let on_disk = std::str::from_utf8(path)
            .is_ok_and(|path| safe_path(path) && root.join(path).symlink_metadata().is_ok_and(|meta| !meta.is_dir()));
        if on_disk {
            wanted.extend_from_slice(path);
            wanted.push(0);
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let args = ["--literal-pathspecs", "add", "--force", "--intent-to-add", "--pathspec-from-file=-", "--pathspec-file-nul"];
    run("git", root, &args, Run { index: Index::Isolated(scratch), stdin: Some(&wanted), ..Run::default() }).await.map(|_| ())
}

const OVER_LIMIT: &str = "This change is over the 64 MB review limit.";

/// An index of this many bytes is of thousands of files: a diff there is listed before it is
/// written, to be written in parts (`parts`).
const LARGE_INDEX: u64 = 512 * 1024;
/// The most Gits at once for one diff: past these they wait on each other.
const MOST_PARTS: usize = 6;

/// Whether a look through the repository's files takes a while, as its index tells at once.
pub async fn is_large(root: &Path) -> bool {
    let index = places(root).await.ok().and_then(|places| std::fs::metadata(&places.index).ok());
    index.is_some_and(|index| index.len() >= LARGE_INDEX)
}

/// `git diff` with `args`, which end the options, and the flags every review uses, with Git's raw
/// record of each file read in the same run, so the patch and the sides it names agree.
async fn diff_with_changes(root: &Path, args: &[&str], scratch: Option<&Scratch>) -> Result<(Patch, Vec<Change>)> {
    let parts = std::thread::available_parallelism().map_or(1, usize::from).div_ceil(2).min(MOST_PARTS);
    let written = if is_large(root).await { diff_in_parts(root, args, scratch, parts).await } else { None };
    let (list, written) = match written {
        Some(written) => written?,
        None => {
            let output = diff(root, &["--patch", "--unified=3"], args, &[], scratch).await?;
            let said = output.len() - raw_records(&output).1.len();
            let list = output[..said].to_vec();
            (list, vec![(output, said)])
        }
    };
    // Each piece stays where Git's output was read into: a large patch is never held twice. A file
    // Git takes for text need not be UTF-8 (Latin-1, or a damaged image without a NUL): its bad
    // bytes read as U+FFFD, rather than one file failing the whole review.
    let pieces = written.into_iter().map(|(mut output, said)| {
        output.drain(..said);
        lossy(output)
    });
    let patch = Patch::from_pieces(pieces.collect());
    let changes = changes(&raw_records(&list).0, &patch);
    Ok((patch, changes))
}

/// The raw records of `git diff`, and what `flags` add, of the files `names` name; all with none.
async fn diff(root: &Path, flags: &[&str], args: &[&str], names: &[String], scratch: Option<&Scratch>) -> Result<Vec<u8>> {
    let room = if names.is_empty() { 0 } else { LIMIT / MOST_PARTS };
    let mut all = vec!["diff", "--raw", "-z", "--no-abbrev", "--full-index"];
    all.extend(DIFF_FLAGS);
    all.extend(flags);
    all.extend(args);
    all.extend(names.iter().map(String::as_str));
    run_bytes("git", root, &all, Run { index: scratch.into(), room, ..Run::default() }, LIMIT as u64)
        .await
        .map_err(|error| if error == TOO_LARGE { OVER_LIMIT.to_string() } else { error })
}

/// A diff's raw records, and what each Git wrote of it in order, with where its patch starts there.
type Written = (Vec<u8>, Vec<(Vec<u8>, usize)>);

/// The same records and patch as one `git diff` writes, from at most `most` at once. None where
/// they don't add up to it: a file changed meanwhile, or is named in a way that can't be asked for.
async fn diff_in_parts(root: &Path, args: &[&str], scratch: Option<&Scratch>, most: usize) -> Option<Result<Written>> {
    let list = diff(root, &[], args, &[], scratch).await.ok()?;
    let mut at = 0;
    let (records, rest) = raw_records(&list);
    let ends = records.into_iter().map(|record| {
        // Its colon, modes, ids and status, then its paths, each ended by a NUL.
        at += list[at..].iter().position(|byte| *byte == 0).map_or(0, |end| end + 1);
        at += record.paths.iter().map(|path| path.len() + 1).sum::<usize>();
        (at, record.paths)
    });
    let parts = parts::split(&ends.collect::<Vec<_>>(), most).filter(|_| rest.is_empty())?;
    let write = |part: &parts::Part| {
        let names = part.names.clone();
        async move { diff(root, &["--patch", "--unified=3"], args, &names, scratch).await }
    };
    let written: Result<Vec<Vec<u8>>> = futures_util::future::try_join_all(parts.iter().map(write)).await;
    let written = match written {
        Ok(written) => written,
        Err(error) => return (error == OVER_LIMIT).then_some(Err(error)),
    };
    let mut pieces = Vec::with_capacity(parts.len());
    for (part, output) in parts.iter().zip(written) {
        let start = part.patch_in(&list, &output)?;
        pieces.push((output, start));
    }
    let size: usize = pieces.iter().map(|(output, start)| output.len() - start).sum();
    Some(if size > LIMIT { Err(OVER_LIMIT.to_string()) } else { Ok((list, pieces)) })
}

/// One of Git's raw records (`--raw -z`): `:old-mode new-mode old-id new-id status`, then its path,
/// or for a rename or copy its two paths.
struct Record<'a> {
    old_mode: &'a str,
    new_mode: &'a str,
    old_oid: &'a str,
    new_oid: &'a str,
    status: u8,
    paths: Vec<&'a [u8]>,
}

/// The raw records at the start of `output`, and the patch after the empty record that ends them.
fn raw_records(output: &[u8]) -> (Vec<Record<'_>>, &[u8]) {
    let mut records = Vec::new();
    let mut rest = output;
    fn field<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
        let end = rest.iter().position(|byte| *byte == 0)?;
        let (value, after) = rest.split_at(end);
        *rest = &after[1..];
        Some(value)
    }
    while rest.first() == Some(&b':') {
        let Some(head) = field(&mut rest) else { break };
        let head = std::str::from_utf8(&head[1..]).unwrap_or("");
        let parts: Vec<&str> = head.split(' ').collect();
        let [old_mode, new_mode, old_oid, new_oid, status, ..] = parts[..] else { break };
        let status = status.as_bytes().first().copied().unwrap_or(b'?');
        let count = if matches!(status, b'R' | b'C') { 2 } else { 1 };
        let paths: Vec<&[u8]> = (0..count).map_while(|_| field(&mut rest)).collect();
        records.push(Record { old_mode, new_mode, old_oid, new_oid, status, paths });
    }
    (records, rest.strip_prefix(b"\0").unwrap_or(rest))
}

/// How many of the patch's files a record has: a change of type (a file turned into a link) is a
/// deletion and an addition, and a conflict in the index has none.
fn sections(record: &Record<'_>) -> usize {
    match record.status {
        b'T' => 2,
        b'U' => 0,
        _ => 1,
    }
}

/// Each of the patch's files as a change's sides, from Git's records, in the patch's order. A side
/// Git did not hash (the working tree's) takes its id from the patch's `index` line for the same
/// file; without one, its contents did not change, so they are the old side's. With records and
/// patch out of step, a working tree side has no id and is never read.
fn changes(records: &[Record<'_>], patch: &Patch) -> Vec<Change> {
    let indexes = index_lines(patch);
    let in_step = indexes.len() == records.iter().map(sections).sum::<usize>();
    let side = |path: Option<&&[u8]>, mode: &str, oid: Option<&str>| {
        Some(Side { path: std::str::from_utf8(path?).ok()?.to_string(), mode: mode.to_string(), oid: oid?.to_string() })
    };
    let hashed = |oid: &str| !oid.bytes().all(|byte| byte == b'0');
    let mut at = 0;
    let mut out = Vec::new();
    for record in records {
        let count = sections(record);
        // The id of the new side, from the last of the record's sections.
        let new_oid = if hashed(record.new_oid) {
            Some(record.new_oid)
        } else if in_step && count > 0 {
            Some(indexes[at + count - 1].unwrap_or(record.old_oid)).filter(|oid| hashed(oid))
        } else {
            None
        };
        at += count;
        let old = side(record.paths.first(), record.old_mode, Some(record.old_oid));
        let new = side(record.paths.last(), record.new_mode, new_oid);
        match record.status {
            b'U' => {}
            b'T' => out.extend([Change { old, new: None }, Change { old: None, new }]),
            b'A' => out.push(Change { old: None, new }),
            b'D' => out.push(Change { old, new: None }),
            _ => out.push(Change { old, new }),
        }
    }
    out
}

/// For each file of a patch, in order, the new side's id from its `index` line, if it has one.
fn index_lines(patch: &Patch) -> Vec<Option<&str>> {
    let mut found = Vec::new();
    let mut in_header = false;
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            found.push(None);
            in_header = true;
        } else if line.starts_with("@@") {
            in_header = false;
        } else if in_header
            && let Some(rest) = line.strip_prefix("index ")
            && let Some(last) = found.last_mut()
        {
            *last = rest.split(' ').next().and_then(|ids| ids.split_once("..")).map(|(_, new)| new);
        }
    }
    found
}

/// How many of the files' contents on either side of `from`..`to` the repository lacks. A partial
/// clone may: Yin fetches nothing, and Git, told not to, looks through every object it has
/// before saying one is missing, minutes in a large repository. Asking first takes milliseconds.
async fn missing_blobs(root: &Path, from: &str, to: &str) -> Result<usize> {
    let raw = run_bytes("git", root, &["diff-tree", "-r", "-z", "--no-renames", from, to], Run::default(), LIMIT as u64)
        .await
        .map_err(|error| if error == TOO_LARGE { OVER_LIMIT.to_string() } else { error })?;
    let (records, _) = raw_records(&raw);
    // Files and links have contents; a submodule's commit is not in this repository anyway.
    let wanted = |mode: &str, oid: &str| (mode.starts_with("10") || mode == "120000") && oid.bytes().any(|byte| byte != b'0');
    let mut ids = String::new();
    for record in &records {
        for (mode, oid) in [(record.old_mode, record.old_oid), (record.new_mode, record.new_oid)] {
            if wanted(mode, oid) {
                ids.push_str(oid);
                ids.push('\n');
            }
        }
    }
    Ok(missing(root, &ids).await?.len())
}

/// Which of `ids`, one a line, the repository lacks: a partial clone's, which Yin never fetches.
pub async fn missing(root: &Path, ids: &str) -> Result<HashSet<String>> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    // Fed while its answers are read: written whole first, a large change fills both pipes.
    let run = Run { stdin: Some(ids.as_bytes()), ..Run::default() };
    let found = run_bytes("git", root, &["cat-file", "--batch-check=%(objectname)"], run, LIMIT as u64).await?;
    let found = String::from_utf8_lossy(&found);
    Ok(found.lines().filter_map(|line| line.strip_suffix(" missing")).map(String::from).collect())
}

/// Whether the repository is a partial clone, which may lack any object, trees too.
async fn is_partial(root: &Path) -> bool {
    let promisors = git(root, &["config", "--get-regexp", r"^remote\..*\.promisor$"]).await.unwrap_or_default();
    promisors.lines().any(|line| line.ends_with(" true"))
}

pub fn checked(patch: Patch) -> Result<Patch> {
    if patch.len() > LIMIT {
        return Err(OVER_LIMIT.into());
    }
    Ok(patch)
}

/// A commit id, abbreviated or whole: 40 hex digits in SHA-1, 64 in SHA-256.
fn is_commit_id(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// The commit `n` first parents below a commit id, which no one else names; None where history is shorter.
pub async fn first_parent(root: &Path, id: &str, n: usize) -> Option<String> {
    if !is_commit_id(id) {
        return None;
    }
    try_git(root, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{id}~{n}^{{commit}}")]).await
}

/// The commit someone names (a ref, or a revset in Jujutsu), as its id.
pub async fn commit_id(root: &Path, reference: &str) -> Result<String> {
    if let Some(repo) = crate::jj::of(root) {
        match crate::jj::commit_id(root, reference).await {
            Err(_) if repo.colocated => {}
            found => return found,
        }
    }
    try_git(root, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{reference}^{{commit}}")])
        .await
        .ok_or_else(|| format!("{reference} is not a commit in this repository."))
}

pub async fn resolve_commit(root: &Path, reference: &str) -> Result<String> {
    if !is_commit_id(reference) {
        return Err(format!("{reference} is not a commit id."));
    }
    commit_named(root, reference).await
}

/// The id of the commit a branch, or any other name Git takes, is at.
pub async fn commit_named(root: &Path, name: &str) -> Result<String> {
    try_git(root, &["rev-parse", "--verify", "--quiet", "--end-of-options", &format!("{name}^{{commit}}")])
        .await
        .ok_or_else(|| format!("Commit {name} is not in this repository."))
}

pub fn repository_name(root: &Path) -> String {
    root.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The commit the working tree sits on, and what to call it.
#[derive(Clone, Debug)]
pub struct Head {
    pub commit: Option<String>,
    pub name: String,
    /// In a Jujutsu workspace read through jj, its working copy.
    pub jj: Option<crate::jj::WorkingCopy>,
}

/// The working tree's head: in a Jujutsu workspace, its working copy's parent, as `jj` must say
/// when Git has no HEAD there. `status` has Git's, when the repository was looked at.
pub async fn head_and_branch(root: &Path, status: Option<&Status>) -> Result<Head> {
    let git = async || {
        let (commit, name) = match status {
            Some(status) => status.head_and_branch(root).await,
            None => git_branch(root).await,
        };
        Head { commit, name, jj: None }
    };
    let Some(repo) = crate::jj::of(root) else { return Ok(git().await) };
    if !repo.colocated {
        let copy =
            crate::jj::working_copy(root).await.map_err(|why| format!("Reading this Jujutsu workspace needs jj: {why}"))?;
        return Ok(Head { commit: copy.head.clone(), name: copy.name.clone(), jj: Some(copy) });
    }
    let (copy, git) = tokio::join!(crate::jj::working_copy(root), git());
    match copy {
        // Colocated, Git's HEAD is the working copy's parent, unless Git has moved it since (a
        // checkout, a commit) and jj has not looked: then the files on disk are Git's. And when jj
        // can't say, Git can.
        Ok(copy) if copy.head == git.commit => Ok(Head { commit: copy.head.clone(), name: copy.name.clone(), jj: Some(copy) }),
        _ => Ok(git),
    }
}

/// The branch the repository is on, or what stands for one: a detached HEAD's short id.
pub async fn current_branch(moment: &Moment) -> String {
    moment.head().await.map_or_else(|_| "unborn".into(), |head| head.name.clone())
}

async fn git_branch(root: &Path) -> (Option<String>, String) {
    let (head, branch) = tokio::join!(try_git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]), branch_name(root));
    let branch = branch.unwrap_or_else(|| detached_name(head.as_deref()));
    (head, branch)
}

async fn branch_name(root: &Path) -> Option<String> {
    try_git(root, &["branch", "--show-current"]).await
}

/// What stands for a branch where there is none: the commit's short id.
fn detached_name(head: Option<&str>) -> String {
    head.map(|sha| sha[..7.min(sha.len())].to_string()).unwrap_or_else(|| "unborn".into())
}

/// A run of commits to review, from the first to the last, diffed from the first one's parent.
pub struct Commits {
    pub label: String,
    pub first: String,
    pub parent: String,
    pub to: String,
    /// Whether this partial clone lacks contents the diff needs, which Yin never downloads.
    pub lacking: bool,
}

impl Commits {
    /// Why they can't be read here, and how to make them readable.
    pub fn lacking_message(&self) -> String {
        // The empty tree is named in full: it is no commit, so Git can't find it by a prefix.
        let from = if is_empty_tree(&self.parent) { &self.parent[..] } else { &self.parent[..12] };
        format!(
            "This partial clone lacks some of the files these commits change, and Yin never downloads into the repository. \
             `git diff {from} {} >/dev/null` downloads them; then try again.",
            &self.to[..12]
        )
    }
}

/// The commits a scope is of: none when it ends at the files on disk, or is a pull request. A run
/// of Jujutsu's changes is the commits they are now.
pub async fn commits_of(root: &Path, scope: &Scope) -> Result<Option<Commits>> {
    match scope {
        Scope::Commits { from, to } => commits(root, from, to).await.map(Some),
        Scope::Changes { from, to, .. } if crate::jj::of(root).is_none() => {
            if crate::stack::on_disk(from, to) {
                Ok(None)
            } else {
                commits(root, from, to).await.map(Some)
            }
        }
        Scope::Changes { from, to, .. } => {
            let run = crate::jj::run_of(root, from, to).await?;
            if run.on_disk {
                return Ok(None);
            }
            Ok(Some(Commits { label: run.label, ..commits(root, &run.from, &run.to).await? }))
        }
        _ => Ok(None),
    }
}

/// A commit's first parent, or the empty tree before a root commit.
async fn parent_of(root: &Path, commit: &str) -> String {
    match try_git(root, &["rev-parse", "--verify", "--quiet", &format!("{commit}^")]).await {
        Some(parent) => parent,
        None => empty_tree(root).await.to_string(),
    }
}

async fn commits(root: &Path, from: &str, to: &str) -> Result<Commits> {
    let (mut to, mut first) = (resolve_commit(root, to).await?, resolve_commit(root, from).await?);
    // The page may name the ends either way round: the older one is where the run starts.
    if first != to && git(root, &["merge-base", "--is-ancestor", &to, &first]).await.is_ok() {
        std::mem::swap(&mut first, &mut to);
    }
    // The range starts at the first chosen commit, so diff from its parent.
    let parent = parent_of(root, &first).await;
    let lacking = match missing_blobs(root, &parent, &to).await {
        Ok(missing) => missing > 0,
        // A partial clone without trees can't even list the files: they are not here either.
        Err(_) if is_partial(root).await => true,
        Err(error) => return Err(error),
    };
    let (short_first, short_to) = (&first[..7], &to[..7]);
    let label = if first == to { format!("Commit {short_to}") } else { format!("Commits {short_first}–{short_to}") };
    Ok(Commits { label, first, parent, to, lacking })
}

/// The commits' diff, read here: their contents must all be in the repository.
pub async fn read_commits(moment: &Moment, scope: &Scope, commits: &Commits) -> Result<Review> {
    let root = moment.root();
    if commits.lacking {
        return Err(commits.lacking_message());
    }
    // jj keeps a commit's conflicts in its tree as files of its own, which Git would show.
    if crate::jj::of(root).is_some() {
        let (parent, to) = (commits.parent.as_str(), commits.to.as_str());
        let parent = async { !is_empty_tree(parent) && crate::jj::is_conflicted(root, parent).await };
        let (parent, to) = tokio::join!(parent, crate::jj::is_conflicted(root, to));
        if parent || to {
            return Err(CONFLICTED.into());
        }
    }
    let branch = current_branch(moment).await;
    let (patch, changes) = diff_with_changes(root, &[commits.parent.as_str(), commits.to.as_str(), "--"], None).await?;
    Ok(Review {
        repository: repository_name(root),
        branch,
        scope: scope.clone(),
        label: commits.label.clone(),
        base: None,
        old: Ref::Commit(commits.parent.clone()),
        new: Ref::Commit(commits.to.clone()),
        patch: checked(patch)?,
        changes: Some(changes),
        remote: false,
        forge: None,
    })
}

const CONFLICTED: &str =
    "A commit this review compares has conflicts, which jj keeps as files Git would show as changes. Resolve them first.";

pub async fn read_review(moment: &Moment, scope: &Scope) -> Result<Review> {
    let root = moment.root();
    let repository = repository_name(root);

    let jj = crate::jj::of(root).is_some();
    // Changes up to the working copy, when those are what is under review.
    let run = match scope {
        Scope::Changes { from, to, .. } if jj => Some(crate::jj::run_of(root, from, to).await?),
        Scope::Changes { from, to, .. } => Some(crate::stack::to_disk(root, from, to).await?),
        _ => None,
    };
    let (requested, staged, all) = match scope {
        Scope::All { base } => (base.as_deref(), false, true),
        Scope::Staged { .. } if jj => return Err("Jujutsu has no staging area: review the working copy instead.".into()),
        Scope::Staged { .. } => (None, true, false),
        Scope::Uncommitted { .. } | Scope::Changes { .. } => (None, false, false),
        Scope::Commits { .. } | Scope::Pr { .. } => return Err("Commits and pull requests are not read from disk.".into()),
    };
    // The first of several changes, whose parent they are compared with: alone, the working copy's
    // is the commit it sits on.
    let first = run.as_ref().filter(|run| run.from != run.to).map(|run| run.from.as_str());
    let start = async {
        let (found, base) = tokio::join!(moment.head(), async { if all { moment.base(requested).await } else { Ok(None) } });
        let found = found?;
        if let Some(copy) = &found.jj
            && copy.merge
            && !all
            && first.is_none()
        {
            return Err(
                "The working copy merges several commits, which Git can't compare it with; review the stack instead.".to_string()
            );
        }
        let compared = match first {
            Some(first) => Compared { base: None, from: Some(parent_of(root, first).await) },
            None if all => compare(moment, requested, base, found).await?,
            None => Compared::default(),
        };
        let from = match compared.from.or_else(|| found.commit.clone()) {
            Some(from) => from,
            None => empty_tree(root).await.to_string(),
        };
        // jj keeps a commit's conflicts in its tree as files of its own, which Git would show.
        if let Some(copy) = &found.jj {
            let conflicted = if Some(&from) == found.commit.as_ref() {
                copy.conflicted
            } else {
                !is_empty_tree(&from) && crate::jj::is_conflicted(root, &from).await
            };
            if conflicted {
                return Err(CONFLICTED.into());
            }
        }
        Ok((compared.base, from, found.name.clone()))
    };
    // The index the files on disk are read through, side by side with where the diff starts; a
    // Jujutsu workspace's is read from the commit it sits on, so it waits for that.
    let index = async {
        if staged {
            return Ok(None);
        }
        match if jj { Some(moment.head().await?) } else { None } {
            Some(found) => worktree_index(root, found.commit.as_deref(), found.jj.as_ref(), None).await.map(Some),
            None => worktree_index(root, None, None, moment.status()).await.map(Some),
        }
    };
    let (start, index) = tokio::join!(start, index);
    let (base, from, branch) = start?;
    let sides: &[&str] = if staged { &["--cached", from.as_str(), "--"] } else { &[from.as_str(), "--"] };
    let (patch, changes) = diff_with_changes(root, sides, index?.as_ref()).await?;
    let label = if all {
        match &base {
            // On the base branch itself the "branch" is just its uncommitted work.
            Some(base)
                if base != &branch
                    && base.trim_start_matches("origin/") != branch
                    && base.strip_suffix("@origin") != Some(&branch) =>
            {
                format!("{branch} vs {base}")
            }
            _ => branch.clone(),
        }
    } else if let Some(run) = run {
        run.label
    } else {
        format!(
            "{branch} · {}",
            if staged {
                "staged"
            } else if jj {
                "working copy"
            } else {
                "uncommitted"
            }
        )
    };
    Ok(Review {
        repository,
        branch,
        scope: scope.clone(),
        label,
        base,
        old: Ref::Commit(from),
        new: if staged { Ref::Index } else { Ref::Worktree },
        patch: checked(patch)?,
        changes: Some(changes),
        remote: false,
        forge: None,
    })
}

/// Local and remote branches, most recently committed first.
pub async fn list_branches(root: &Path) -> Result<Vec<String>> {
    if let Some(repo) = crate::jj::of(root) {
        match crate::jj::bookmarks(root).await {
            Err(_) if repo.colocated => {}
            found => return found,
        }
    }
    let out = git(
        root,
        &["for-each-ref", "--sort=-committerdate", "--count=300", "--format=%(refname:short)", "refs/heads", "refs/remotes"],
    )
    .await?;
    Ok(out.lines().filter(|r| !r.is_empty() && !r.ends_with("/HEAD") && *r != "origin").map(String::from).collect())
}

/// The repository as it was last looked at: alike while nothing changed in it.
#[derive(Default, PartialEq)]
pub struct Fingerprint {
    said: String,
    /// Each changed file's size and time.
    files: Vec<(String, Option<Stamp>)>,
}

type Stamp = (u64, std::time::SystemTime);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

impl Fingerprint {
    /// Whether the files that had changed are as they were, which is all this asks.
    pub fn stands(&self, root: &Path) -> bool {
        self.files.iter().all(|(path, was)| stamp(&root.join(path)) == *was)
    }
}

/// What one `git status` says: HEAD and its branch, and every path that is not as HEAD has it.
#[derive(Debug, Default, PartialEq)]
pub struct Status {
    head: Option<String>,
    /// HEAD's branch as Git says it here, which is no name in parentheses (`(detached)`).
    branch: String,
    /// Something is not committed, or Git could not say.
    pub dirty: bool,
    /// The files not tracked and not ignored, each ended by a NUL, as Git reads a list of paths.
    untracked: Vec<u8>,
    /// The tracked ones that are not as HEAD has them, likewise.
    changed: Vec<u8>,
}

impl Status {
    /// Read from `git status --porcelain=v2 --branch -z`, with each path that changed.
    fn read(said: &[u8]) -> (Status, Vec<&[u8]>) {
        let (mut status, mut paths) = (Status::default(), Vec::new());
        let mut entries = said.split(|byte| *byte == 0).filter(|entry| !entry.is_empty());
        while let Some(entry) = entries.next() {
            // What comes before a path, by the kind of entry: a change, a rename or copy (followed
            // by the path it came from), a conflict, and a file not tracked.
            let fields = match entry[0] {
                b'#' => {
                    let header = String::from_utf8_lossy(entry);
                    if let Some(id) = header.strip_prefix("# branch.oid ") {
                        status.head = Some(id.to_string()).filter(|id| id != "(initial)");
                    } else if let Some(name) = header.strip_prefix("# branch.head ") {
                        status.branch = name.to_string();
                    }
                    continue;
                }
                b'1' => 8,
                b'2' => 9,
                b'u' => 10,
                b'?' => 1,
                _ => continue,
            };
            status.dirty = true;
            let Some(path) = entry.splitn(fields + 1, |byte| *byte == b' ').nth(fields) else { continue };
            paths.push(path);
            let list = if entry[0] == b'?' { &mut status.untracked } else { &mut status.changed };
            // A path a file was renamed from is one that changed, too.
            for path in std::iter::once(path).chain((entry[0] == b'2').then(|| entries.next()).flatten()) {
                list.extend_from_slice(path);
                list.push(0);
            }
        }
        (status, paths)
    }

    /// What it found changed of the tracked files; none before the first commit.
    fn changed(&self) -> Option<Changed> {
        Some(Changed { paths: self.changed.clone(), id: self.head.as_ref()?.len() / 2 })
    }

    /// The id of an empty file here, by the length of HEAD's; none before the first commit.
    fn empty_file(&self) -> Option<&'static str> {
        match self.head.as_ref()?.len() {
            40 => Some("e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"),
            64 => Some("473a0f4c3be8a93681a267e3b1e9a7dcda1185436fe141f7749120a303721813"),
            _ => None,
        }
    }

    /// HEAD's commit, and its branch or what stands for one.
    async fn head_and_branch(&self, root: &Path) -> (Option<String>, String) {
        // In parentheses Git says what it is instead, or a branch is named so: then it is asked.
        let branch = if self.branch.starts_with('(') { branch_name(root).await } else { Some(self.branch.clone()) };
        (self.head.clone(), branch.unwrap_or_else(|| detached_name(self.head.as_deref())))
    }
}

/// A cheap summary of the working tree: HEAD, the status of every changed
/// path, and each changed file's size and modification time, so a second edit
/// to an already modified file still counts as a change. And what it was read from, unless Git
/// could not say.
pub async fn look(root: &Path) -> (Fingerprint, Option<Status>) {
    let mut args =
        vec!["status", "--porcelain=v2", "--branch", "--no-ahead-behind", "-z", "--untracked-files=all", "--no-renames"];
    // Any jj command adds an operation; its own folder is no change to review.
    let jj = crate::jj::of(root);
    if jj.is_some() {
        args.extend(["--", ":(exclude,top).jj"]);
    }
    let said = run_bytes("git", root, &args, Run::default(), u64::MAX).await.ok();
    let head = match &said {
        Some(_) => None,
        None => try_git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]).await,
    };
    let root = root.to_path_buf();
    // Off the server's one thread: a tree with many changed files takes a while to stat.
    let stat = move || {
        let operations = jj.map(|repo| crate::jj::operations(&repo)).unwrap_or_default();
        let (status, paths) = said.as_deref().map(Status::read).unzip();
        let head = status.as_ref().map_or(head.as_deref(), |status| status.head.as_deref()).unwrap_or_default();
        let mut out = format!("{head}\n{operations}\n");
        // What Git says of each path, but not of the branch: another name for the same commit, or
        // a remote it is behind, is no change to review.
        for entry in said.iter().flat_map(|said| said.split(|byte| *byte == 0)).filter(|entry| !entry.starts_with(b"#")) {
            out.push_str(&String::from_utf8_lossy(entry));
            out.push('\0');
        }
        let named = paths.into_iter().flatten().filter_map(|path| std::str::from_utf8(path).ok());
        let files = named.filter(|path| safe_path(path)).map(|path| (path.to_string(), stamp(&root.join(path)))).collect();
        (Fingerprint { said: out, files }, status)
    };
    tokio::task::spawn_blocking(stat).await.unwrap_or_default()
}

/// Every branch and tag, where each points, and which is checked out: what a review turns on that a
/// look at the files does not see.
pub async fn refs(root: &Path) -> Result<String> {
    git(root, &["for-each-ref", "--format=%(HEAD)%(objectname)%(symref) %(refname)"]).await
}

pub fn safe_path(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.split(['/', '\\']).any(|part| part == "..")
}

pub const NOT_FILE: &str = "Not a file in the repository.";
pub const CHANGED: &str = "This file changed since the review was read.";

/// One side of a file, for expanding context around hunks. The index is read at stage 0, so a
/// path like `2:a.ts` is never taken for a stage.
pub async fn read_side(root: &Path, reference: &Ref, path: &str) -> Result<String> {
    if !safe_path(path) {
        return Err("Bad path.".into());
    }
    let object = match reference {
        Ref::Worktree => return read_worktree(root, path).await,
        Ref::Index => format!(":0:{path}"),
        Ref::Commit(sha) => format!("{sha}:{path}"),
    };
    // Bounded like the working tree's: a huge file with a small change must not be read whole.
    run_bytes("git", root, &["cat-file", "blob", &object], Run::default(), TEXT_LIMIT).await.map(lossy)
}

/// Text that need not be UTF-8, with its bad bytes as U+FFFD.
pub fn lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// One side of a file as bytes, up to `limit`: a link is no image or document, so it is refused.
pub async fn read_side_bytes(root: &Path, reference: &Ref, path: &str, limit: u64) -> Result<Vec<u8>> {
    if !safe_path(path) {
        return Err("Bad path.".into());
    }
    let object = match reference {
        Ref::Worktree => return read_worktree_file(root, path, limit).await,
        Ref::Index => format!(":0:{path}"),
        Ref::Commit(sha) => format!("{sha}:{path}"),
    };
    // `cat-file blob` is the bytes as stored: no textconv, no filters.
    run_bytes("git", root, &["cat-file", "blob", &object], Run::default(), limit).await
}

/// A regular file at a commit by its path, up to `limit`: a link or a submodule is refused.
pub async fn read_at_commit(root: &Path, sha: &str, path: &str, limit: u64) -> Result<Vec<u8>> {
    if !safe_path(path) {
        return Err("Bad path.".into());
    }
    let literal = format!(":(literal){path}");
    let listed =
        run_bytes("git", root, &["ls-tree", "-z", "--full-tree", sha, "--", &literal], Run::default(), 64 * 1024).await?;
    // `mode type id<TAB>path`, for the one path asked for.
    let listed = String::from_utf8_lossy(&listed);
    let (meta, listed_path) = listed.trim_end_matches('\0').split_once('\t').ok_or_else(|| NOT_FILE.to_string())?;
    let mut meta = meta.split(' ');
    let (Some(mode), Some("blob"), Some(oid)) = (meta.next(), meta.next(), meta.next()) else { return Err(NOT_FILE.into()) };
    if listed_path != path || !matches!(mode, "100644" | "100755") {
        return Err(NOT_FILE.into());
    }
    run_bytes("git", root, &["cat-file", "blob", oid], Run::default(), limit).await
}

/// A changed file's side exactly as the review read it, up to `limit`: by its id, or from the
/// working tree, which is read again and must still hash to that id.
pub async fn read_change(root: &Path, reference: &Ref, side: &Side, limit: u64) -> Result<Vec<u8>> {
    // A link or a submodule has no contents of its own to show.
    if !matches!(side.mode.as_str(), "100644" | "100755") {
        return Err(NOT_FILE.into());
    }
    let Ref::Worktree = reference else {
        return run_bytes("git", root, &["cat-file", "blob", &side.oid], Run::default(), limit).await;
    };
    let bytes = read_worktree_file(root, &side.path, limit).await?;
    // Hashed as Git hashed it for the diff, through the path's filters.
    let path = format!("--path={}", side.path);
    let now = run("git", root, &["hash-object", &path, "--stdin"], Run { stdin: Some(&bytes), ..Run::default() }).await?;
    if now.trim() != side.oid {
        return Err(CHANGED.into());
    }
    Ok(bytes)
}

/// A file of the working tree as Git sees it: a link's text is where it points, never what it
/// points at, and nothing is read from outside the repository.
async fn read_worktree(root: &Path, path: &str) -> Result<String> {
    let (root, path) = (root.to_path_buf(), path.to_string());
    let bytes = tokio::task::spawn_blocking(move || worktree_text(&root, &path)).await.map_err(|error| error.to_string())??;
    Ok(lossy(bytes))
}

/// A regular file of the working tree, up to `limit` bytes.
async fn read_worktree_file(root: &Path, path: &str, limit: u64) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let (owned_root, owned_path) = (root.to_path_buf(), path.to_string());
    let file = tokio::task::spawn_blocking(move || open_in_repo(&owned_root, &owned_path))
        .await
        .map_err(|error| error.to_string())??;
    if file.metadata().map(|meta| meta.len()).unwrap_or(0) > limit {
        return Err(TOO_LARGE.into());
    }
    let mut bytes = Vec::new();
    // It may grow after it was measured.
    tokio::fs::File::from_std(file)
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

/// The folder a path is in, opened by walking from the repository's own one name at a time without
/// following a link anywhere on the way, and the path's last name. Nothing outside the repository
/// can be reached, even through a folder swapped for a link while the walk is under way.
#[cfg(unix)]
fn walk_in_repo<'a>(root: &Path, path: &'a str) -> Result<(rustix::fd::OwnedFd, &'a str)> {
    use rustix::fs::{Mode, OFlags};
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    let not_file = |_| NOT_FILE.to_string();
    let mut folder =
        rustix::fs::open(root, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty()).map_err(not_file)?;
    for part in folders.split('/').filter(|part| !part.is_empty()) {
        if part == "." || part == ".." {
            return Err(NOT_FILE.into());
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        folder = rustix::fs::openat(&folder, part, flags, Mode::empty()).map_err(not_file)?;
    }
    if name.is_empty() || name == "." || name == ".." {
        return Err(NOT_FILE.into());
    }
    Ok((folder, name))
}

/// A regular file of the working tree, opened: not a link, and not a pipe or a device, which could
/// hold a read forever (it is opened without waiting, and checked once open).
#[cfg(unix)]
fn open_in_repo(root: &Path, path: &str) -> Result<std::fs::File> {
    use rustix::fs::{FileType, Mode, OFlags};
    let (folder, name) = walk_in_repo(root, path)?;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = rustix::fs::openat(&folder, name, flags, Mode::empty()).map_err(|_| NOT_FILE.to_string())?;
    let stat = rustix::fs::fstat(&file).map_err(|error| error.to_string())?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Err(NOT_FILE.into());
    }
    Ok(std::fs::File::from(file))
}

/// A working tree path's contents as Git sees it: a link's target, or a regular file's bytes.
#[cfg(unix)]
fn worktree_text(root: &Path, path: &str) -> Result<Vec<u8>> {
    use rustix::fs::{AtFlags, FileType};
    use std::io::Read;
    let (folder, name) = walk_in_repo(root, path)?;
    let stat = rustix::fs::statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| NOT_FILE.to_string())?;
    if FileType::from_raw_mode(stat.st_mode) == FileType::Symlink {
        let target = rustix::fs::readlinkat(&folder, name, Vec::new()).map_err(|error| error.to_string())?;
        return Ok(target.into_bytes());
    }
    let mut bytes = Vec::new();
    open_in_repo(root, path)?.take(LIMIT as u64 + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    if bytes.len() > LIMIT {
        return Err(TOO_LARGE.into());
    }
    Ok(bytes)
}

/// Yin is built for macOS and Linux. Elsewhere a path checked and then opened could be swapped
/// between the two, so the working tree is not read at all.
#[cfg(not(unix))]
fn open_in_repo(_root: &Path, _path: &str) -> Result<std::fs::File> {
    Err("Reading the working tree needs macOS or Linux.".into())
}

#[cfg(not(unix))]
fn worktree_text(root: &Path, path: &str) -> Result<Vec<u8>> {
    open_in_repo(root, path).map(|_| Vec::new())
}

/// The largest file the page may open whole; bigger ones are left out.
const OPEN_LIMIT: u64 = 4 * 1024 * 1024;

/// The regular files in a commit's tree, by path, each with its blob, except those in `changed`,
/// and whether the repository has every file's contents (a partial clone may not). Read from Git,
/// never the working tree, where an ignored file or a link out of the repository could be reached.
pub async fn unchanged_files(root: &Path, tree: &str, changed: &HashSet<String>) -> Result<(HashMap<String, String>, bool)> {
    // Without sizes: looking one up for contents a partial clone lacks searches every object.
    let out = git(root, &["ls-tree", "-r", "-z", "--end-of-options", tree]).await?;
    let mut listed: Vec<(&str, &str)> = Vec::new();
    for entry in out.split('\0') {
        let Some((meta, path)) = entry.split_once('\t') else { continue };
        let mut parts = meta.split_whitespace();
        let (Some(mode), Some("blob"), Some(id)) = (parts.next(), parts.next(), parts.next()) else { continue };
        // Links and submodules have no text of their own.
        if matches!(mode, "100644" | "100755") && !changed.contains(path) {
            listed.push((path, id));
        }
    }
    // Each one's size, or that it is missing, asked all at once.
    let ids: String = listed.iter().flat_map(|(_, id)| [*id, "\n"]).collect();
    let run = Run { stdin: Some(ids.as_bytes()), ..Run::default() };
    let sizes = run_bytes("git", root, &["cat-file", "--batch-check=%(objectname) %(objectsize)"], run, LIMIT as u64).await?;
    let sizes = String::from_utf8_lossy(&sizes);
    let mut complete = true;
    let mut files = HashMap::new();
    for ((path, id), answer) in listed.iter().zip(sizes.lines()) {
        match answer.split_once(' ') {
            Some((_, "missing")) => complete = false,
            Some((_, size)) if size.parse::<u64>().is_ok_and(|size| size <= OPEN_LIMIT) => {
                files.insert(path.to_string(), id.to_string());
            }
            _ => {}
        }
    }
    Ok((files, complete))
}

/// The most lines a search returns, and how much of each.
pub const GREP_LIMIT: usize = 300;
const GREP_WIDTH: usize = 300;

/// Whether a line has `text` in it; capitals in `text` match only capitals.
pub fn finds(text: &str) -> impl Fn(&str) -> bool + '_ {
    let exact = text.chars().any(char::is_uppercase);
    let lower = text.to_lowercase();
    move |line: &str| if exact { line.contains(text) } else { line.to_lowercase().contains(&lower) }
}

/// The lines of one file's text with `text` in them, added to `found` up to the limit.
pub fn grep_text(path: &str, contents: &str, text: &str, found: &mut Vec<(String, u64, String)>) {
    let has = finds(text);
    for (index, line) in contents.lines().enumerate() {
        if found.len() >= GREP_LIMIT {
            return;
        }
        if has(line) {
            found.push((path.to_string(), index as u64 + 1, line.chars().take(GREP_WIDTH).collect()));
        }
    }
}

/// Lines with `text` in a tree's files that `allowed` admits, as path, line and text, added
/// to `found` up to the limit; Git stops once it is reached. Binary files are skipped.
pub async fn grep(
    root: &Path,
    tree: &str,
    text: &str,
    allowed: impl Fn(&str) -> bool,
    found: &mut Vec<(String, u64, String)>,
) -> Result<()> {
    use tokio::io::AsyncBufReadExt;
    let mut args = vec!["grep", "-n", "-I", "-z", "--no-color", "-F"];
    if !text.chars().any(char::is_uppercase) {
        args.push("-i");
    }
    args.extend(["-e", text, "--end-of-options", tree, "--"]);
    let mut child = spawn("git", command("git", root, &args, &Run::default())?)?;
    let Some(stdout) = child.stdout.take() else { return Ok(()) };
    let mut reader = tokio::io::BufReader::new(stdout);
    let prefix = format!("{tree}:");
    // Each match is the tree and path, NUL, the line number, NUL, the text and a newline; a
    // path may hold a newline, so it is read up to its NUL.
    let read = async {
        let (mut path, mut number, mut line) = (Vec::new(), Vec::new(), Vec::new());
        while found.len() < GREP_LIMIT {
            path.clear();
            number.clear();
            line.clear();
            if reader.read_until(0, &mut path).await? == 0
                || reader.read_until(0, &mut number).await? == 0
                || reader.read_until(b'\n', &mut line).await? == 0
            {
                break;
            }
            let path = String::from_utf8_lossy(path.strip_suffix(&[0]).unwrap_or(&path)).into_owned();
            let Some(path) = path.strip_prefix(&prefix) else { continue };
            let number = String::from_utf8_lossy(number.strip_suffix(&[0]).unwrap_or(&number)).parse::<u64>();
            let (Ok(number), true) = (number, allowed(path)) else { continue };
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\n', '\r']);
            found.push((path.to_string(), number, line.chars().take(GREP_WIDTH).collect()));
        }
        Ok::<_, std::io::Error>(())
    };
    match tokio::time::timeout(TIMEOUT, read).await {
        Ok(result) => result.map_err(|error| error.to_string())?,
        Err(_) => return Err("git grep timed out.".into()),
    }
    // Enough found: dropping the child stops Git. Otherwise it ran out, and exit 1 is no
    // match; anything else is a failure, such as an object the repository lacks.
    if found.len() >= GREP_LIMIT {
        return Ok(());
    }
    let output = child.wait_with_output().await.map_err(|error| error.to_string())?;
    match output.status.code() {
        Some(0 | 1) => Ok(()),
        _ => Err(String::from_utf8_lossy(&output.stderr).trim().to_string()),
    }
}

/// A blob's text; a binary one is refused.
pub async fn read_text(root: &Path, blob: &str) -> Result<String> {
    let text = git(root, &["cat-file", "blob", blob]).await.map_err(|_| "Not a text file.".to_string())?;
    if text.contains('\0') {
        return Err("Not a text file.".into());
    }
    Ok(text)
}

/// Whether the repository already has a commit, so it can be read without the network.
pub async fn has_commit(root: &Path, sha: &str) -> bool {
    // `cat-file -e` prints nothing; only its exit status answers.
    git(root, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).await.is_ok()
}

/// For tests: Git on a repository of the test's own.
#[cfg(test)]
pub mod fixture {
    use std::path::Path;
    use std::process::{Command, Stdio};

    /// Git at `dir` and only there, as a test sets its repository up: nothing in the environment
    /// (a Git hook running the tests sets `GIT_DIR` to the checkout) points it at another, and
    /// no one's configuration changes what it does.
    pub fn git(dir: &Path) -> Command {
        let mut command = Command::new("git");
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_COMMON_DIR",
            "GIT_NAMESPACE",
            "GIT_PREFIX",
            "GIT_IMPLICIT_WORK_TREE",
            "GIT_CEILING_DIRECTORIES",
            "GIT_CONFIG",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
        ] {
            command.env_remove(name);
        }
        command
            // No maintenance left running after a commit (a newer Git starts it detached), changing
            // the repository while a test looks at it.
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgSign=false", "-c", "maintenance.auto=false"])
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdout(Stdio::null());
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_review_and_the_picker_compare_a_branch_with_one_base_and_a_failure_is_no_answer() {
        let dir = std::env::temp_dir().join(format!("yin-since-{}", crate::random_token(8)));
        std::fs::create_dir(&dir).unwrap();
        let run = |args: &[&str]| assert!(fixture::git(&dir).args(args).status().unwrap().success(), "git {args:?}");
        run(&["init", "-q", "-b", "main"]);
        run(&["commit", "-q", "--allow-empty", "-m", "one"]);
        let main = try_git(&dir, &["rev-parse", "main"]).await.unwrap();
        run(&["switch", "-q", "-c", "feature"]);
        run(&["commit", "-q", "--allow-empty", "-m", "two"]);
        let compared = |requested: Option<&'static str>, found: Option<&'static str>| {
            let dir = dir.clone();
            async move {
                let head = head_and_branch(&dir, None).await.unwrap();
                compare(&Moment::new(&dir), requested, Ok(found.map(String::from)), &head).await
            }
        };
        let kept = Compared { base: Some("main".into()), from: Some(main.clone()) };
        assert_eq!(compared(None, Some("main")).await, Ok(kept));
        // A branch with nothing in common: a guess is left out, a base asked for refused.
        run(&["switch", "-q", "--orphan", "pages"]);
        run(&["commit", "-q", "--allow-empty", "-m", "own"]);
        assert_eq!(compared(None, Some("main")).await, Ok(Compared::default()));
        assert!(compared(Some("main"), Some("main")).await.unwrap_err().contains("share no history"));
        // A name Git can't read (a jj revset, say): the same.
        assert_eq!(compared(None, Some("trunk()")).await, Ok(Compared::default()));
        assert!(compared(Some("trunk()"), Some("trunk()")).await.unwrap_err().contains("names no commit"));
        // Git failing is no answer that they are unrelated.
        let missing = "f".repeat(40);
        assert!(matches!(since_base(&dir, "main", &missing, None).await, Since::Failed(_)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Asked of the likely base at once, Git says what it says asked for each thing alone; and the
    /// base found is the same, whether or not it was the likely one.
    #[tokio::test]
    async fn the_likely_base_is_asked_about_at_once_and_never_changes_which_it_is() {
        let root = TempDir::for_test("yin-named-");
        let dir = &root.0;
        let run = |args: &[&str]| assert!(fixture::git(dir).args(args).status().unwrap().success(), "git {args:?}");
        let commit = |message: &str| run(&["commit", "-q", "--allow-empty", "-m", message]);
        let agrees = async |what: &str, likely: Option<&str>| {
            let refs = refs(dir).await.unwrap();
            assert_eq!(likely_base(&refs).as_deref(), likely, "{what}");
            let (moment, plain) = (Moment::new(dir), Moment::new(dir));
            moment.has(refs);
            for requested in [None, Some("main"), Some("side"), Some("v1"), Some("gone"), Some("main~0")] {
                let found = moment.base(requested).await;
                assert_eq!(found, find_base(&plain, requested).await, "{what}: {requested:?}");
                let head = head_and_branch(dir, None).await.unwrap();
                let compared = compare(&moment, requested, found.clone(), &head).await;
                assert_eq!(compared, compare(&plain, requested, found.clone(), &head).await, "{what}: {requested:?}");
                if let Ok(Some(name)) = &found
                    && let Some(named) = moment.named(name).await
                {
                    assert_eq!(named.commit, commit_named(dir, name).await.unwrap(), "{what}: {name}");
                }
            }
            moment
        };
        run(&["init", "-q", "-b", "main"]);
        agrees("no commit", None).await;
        commit("one");
        run(&["tag", "-a", "v1", "-m", "v1"]);
        run(&["switch", "-q", "-c", "work"]);
        commit("two");
        assert!(agrees("a branch", Some("main")).await.named("main").await.is_some());
        // A tag of the same name, which Git reads first.
        run(&["tag", "main", "work"]);
        agrees("a tag named as the base", Some("main")).await;
        run(&["tag", "-d", "main"]);
        // The remote's own choice, with and without a branch here; and one it no longer has.
        run(&["branch", "side"]);
        run(&["update-ref", "refs/remotes/origin/side", "side"]);
        run(&["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/side"]);
        commit("three");
        agrees("the remote's branch", Some("side")).await;
        run(&["branch", "-q", "-D", "side"]);
        agrees("the remote's branch, not here", Some("origin/side")).await;
        run(&["update-ref", "-d", "refs/remotes/origin/side"]);
        agrees("the remote's branch is gone", Some("main")).await;
        // They parted twice: more to say than one commit.
        run(&["switch", "-q", "-c", "other", "main"]);
        commit("four");
        run(&["merge", "-q", "--no-edit", "work"]);
        run(&["branch", "-q", "-f", "main", "work"]);
        run(&["switch", "-q", "main"]);
        run(&["merge", "-q", "--no-edit", "other~1"]);
        run(&["switch", "-q", "other"]);
        commit("five");
        assert!(agrees("parted twice", Some("main")).await.named("main").await.is_none());
        run(&["switch", "-q", "--orphan", "pages"]);
        commit("own");
        assert!(agrees("nothing in common", Some("main")).await.named("main").await.is_none());
        for odd in ["-h", "--all", "a..b", "main^", "main:x", "@{u}", "a b", ""] {
            assert_eq!(named(dir, odd).await, None, "{odd}");
        }
    }

    #[tokio::test]
    async fn a_look_says_what_git_would_if_asked_for_each_thing_alone() {
        let root = TempDir::for_test("yin-look-");
        let dir = &root.0;
        let run = |args: &[&str]| assert!(fixture::git(dir).args(args).status().unwrap().success(), "git {args:?}");
        let alone = async || {
            let untracked = run_bytes("git", dir, &["ls-files", "--others", "--exclude-standard", "-z"], Run::default(), 1 << 20);
            (git_branch(dir).await, untracked.await.unwrap())
        };
        let agrees = async |what: &str| {
            let status = look(dir).await.1.unwrap();
            assert_eq!((status.head_and_branch(dir).await, status.untracked.clone()), alone().await, "{what}");
            status
        };
        run(&["init", "-q", "-b", "main"]);
        assert!(!agrees("an unborn branch").await.dirty);
        for name in ["kept", "moved", "gone", "both"] {
            std::fs::write(dir.join(name), format!("{name}\n").repeat(9)).unwrap();
        }
        run(&["add", "."]);
        run(&["commit", "-qm", "one"]);
        assert!(!agrees("a clean tree").await.dirty);
        // Every kind of entry, with names that read like fields, headers or options.
        run(&["mv", "moved", "1 M. N... a b"]);
        std::fs::remove_file(dir.join("gone")).unwrap();
        std::fs::write(dir.join("kept"), "other\n").unwrap();
        std::fs::create_dir_all(dir.join("new/er")).unwrap();
        for name in ["# branch.oid x", "? y", "new\nline", "new/er/ z ", "-N", ":(top)", "\u{e9}", "quo\"te"] {
            std::fs::write(dir.join(name), "u\n").unwrap();
        }
        // Where the file system takes one: a name that is not UTF-8.
        #[cfg(target_os = "linux")]
        std::fs::write(dir.join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"bad\xff")), "u\n").unwrap();
        let status = agrees("a tree with every kind of change").await;
        assert!(status.dirty && status.untracked.split(|byte| *byte == 0).count() > 8);
        // A branch named as Git says there is none, and none.
        run(&["branch", "(detached)"]);
        run(&["symbolic-ref", "HEAD", "refs/heads/(detached)"]);
        assert_eq!(agrees("a branch named (detached)").await.head_and_branch(dir).await.1, "(detached)");
        run(&["checkout", "-q", "--detach"]);
        agrees("no branch").await;
    }

    #[test]
    fn only_commands_that_read_run() {
        let reads = |program: &str, args: &[&str]| refusal(program, args, Writes::Nothing).is_none();
        for args in [
            &["diff", "--raw", "-z", "--patch", "--cached", "HEAD", "--"][..],
            &["diff", "--name-only", "-z", "HEAD~1", "HEAD", "--"],
            &["--literal-pathspecs", "ls-files", "-z"],
            &["cat-file", "blob", "abc"],
            &["hash-object", "--path=a", "--stdin"],
            &["branch", "--show-current"],
            &["config", "--get-regexp", "x"],
            &["remote", "-v"],
            // A search for text that looks like an option, and a path that does.
            &["grep", "-n", "-e", "--output=x", "--end-of-options", "HEAD", "--"],
            &["show", "--end-of-options", "HEAD:--output=x"],
        ] {
            assert!(reads("git", args), "{args:?}");
        }
        for args in [
            &["add", "-N", "x"][..],
            &["--literal-pathspecs", "reset", "-q"],
            &["commit", "-m", "x"],
            &["hash-object", "-w", "--stdin"],
            &["branch", "new"],
            &["config", "user.name", "x"],
            &["remote", "add", "x", "y"],
            &["diff", "--output=/tmp/x"],
            // Of the files on disk, through the repository's index; a path is no second commit.
            &["diff", "--raw", "-z", "--patch"],
            &["diff", "HEAD", "--"],
            &["diff", "HEAD", "--", "a.txt"],
            &["diff", "HEAD", "a.txt"],
            &["fetch"],
            &["checkout", "main"],
        ] {
            assert!(!reads("git", args), "{args:?}");
        }
        assert!(reads("git", &["symbolic-ref", "--quiet", "HEAD"]));
        assert!(!reads("git", &["symbolic-ref", "HEAD", "refs/heads/x"]));
        assert!(!reads("git", &["symbolic-ref", "-d", "HEAD"]));
        assert!(!reads("git", &["config", "--get", "x", "--add", "y"]));
        // Writes into a throwaway index are what it is for, and nothing beyond it.
        let scratch = |args: &[&str]| refusal("git", args, Writes::Scratch).is_none();
        let isolated = |args: &[&str]| refusal("git", args, Writes::Isolated).is_none();
        assert!(isolated(&["--literal-pathspecs", "add", "--intent-to-add", "--pathspec-from-file=-"]));
        // With the repository's objects in sight, adding would touch them.
        assert!(!scratch(&["--literal-pathspecs", "add", "--intent-to-add", "--pathspec-from-file=-"]));
        assert!(isolated(&["read-tree", "--end-of-options", "abc"]));
        assert!(scratch(&["--literal-pathspecs", "reset", "-q", "abc", "--pathspec-from-file=-"]));
        assert!(scratch(&["read-tree", "--end-of-options", "abc"]));
        assert!(scratch(&["diff", "--raw", "-z", "HEAD", "--"]));
        assert!(scratch(&["update-index", "-z", "--skip-worktree", "--stdin"]));
        assert!(scratch(&["update-index", "-z", "--index-info"]));
        assert!(!reads("git", &["update-index", "-z", "--index-info"]));
        assert!(!scratch(&["reset", "--hard", "abc"]));
        assert!(!scratch(&["reset", "abc"]));
        assert!(!scratch(&["read-tree", "-u", "abc"]));
        assert!(!scratch(&["update-index", "--split-index"]));
        assert!(!scratch(&["commit"]));
        assert!(reads("jj", &["--ignore-working-copy", "--at-op=@", "log", "--no-graph"]));
        assert!(reads("jj", &["--ignore-working-copy", "bookmark", "list"]));
        assert!(!reads("jj", &["log"]));
        assert!(!reads("jj", &["--ignore-working-copy", "bookmark", "set", "x"]));
        assert!(reads("gh", &["api", "repos/{owner}/{repo}/pulls"]));
        assert!(reads("gh", &["api", "graphql", "-f", "query=query { viewer { login } }"]));
        assert!(reads("gh", &["pr", "view", "1", "--json", "title"]));
        assert!(!reads("gh", &["api", "-X", "DELETE", "repos/x/y"]));
        assert!(!reads("gh", &["api", "repos/x/y/issues", "-f", "title=x"]));
        assert!(!reads("gh", &["api", "graphql", "-f", "query=mutation { x }"]));
        // A search for the word is no mutation.
        assert!(reads("gh", &["api", "graphql", "-f", "query=query($q: String!) { x }", "-f", "q=mutation is:pr"]));
        assert!(!reads("gh", &["api", "graphql", "-f", "q=x"]));
        // A mutation behind a query, named to run, or a document from a file.
        assert!(!reads("gh", &["api", "graphql", "-f", "query=query A { a } mutation B { b }", "-f", "operationName=B"]));
        assert!(!reads("gh", &["api", "graphql", "-f", "query=query A { a } mutation B { b }"]));
        assert!(!reads("gh", &["api", "graphql", "-F", "query=@op.graphql"]));
        assert!(reads("gh", &["api", "graphql", "-f", "query=query { a { clientMutationId } }"]));
        assert!(!reads("gh", &["pr", "checkout", "1"]));
        assert!(reads("glab", &["api", "--hostname", "gitlab.com", "projects/1"]));
        assert!(!reads("glab", &["mr", "merge", "1"]));
    }

    #[test]
    fn commit_ids() {
        assert!(is_commit_id("abc1234"));
        assert!(is_commit_id(&"a".repeat(64)));
        assert!(!is_commit_id(&"a".repeat(65)));
        assert!(!is_commit_id("--output=/tmp/x"));
        assert!(!is_commit_id("ABC1234"));
        assert!(!is_commit_id("abc"));
    }

    #[tokio::test]
    async fn a_link_reads_as_where_it_points_and_nothing_outside_is_read() {
        let outside = TempDir::for_test("yin-outside-");
        let root = TempDir::for_test("yin-root-");
        std::fs::write(outside.0.join("secret"), "hidden").unwrap();
        std::fs::write(root.0.join("plain.txt"), "hello").unwrap();
        std::os::unix::fs::symlink(outside.0.join("secret"), root.0.join("link")).unwrap();
        std::os::unix::fs::symlink(&outside.0, root.0.join("folder")).unwrap();
        let read = async |path: &str| read_side(&root.0, &Ref::Worktree, path).await;
        assert_eq!(read("plain.txt").await.unwrap(), "hello");
        assert_eq!(read("link").await.unwrap(), outside.0.join("secret").to_string_lossy());
        assert!(read("folder/secret").await.is_err());
    }

    #[test]
    fn raw_records_name_each_side_with_its_id() {
        let mut output = b":100644 100755 aaaa 0000 M\0m.png\0:100644 100644 bbbb bbbb R100\0r.txt\0moved.txt\0".to_vec();
        output.extend(b":000000 100644 0000 cccc A\0n.txt\0:100644 100644 dddd 0000 M\0t.txt\0");
        output.extend(b":100644 100644 eeee 0000 M\0bad\xff.png\0:100644 000000 1111 0000 D\0gone.txt\0\0");
        let patch = [
            "diff --git a/m.png b/m.png\nold mode 100644\nnew mode 100755",
            "diff --git a/r.txt b/moved.txt\nsimilarity index 100%\nrename from r.txt\nrename to moved.txt",
            "diff --git a/n.txt b/n.txt\nnew file mode 100644\nindex 0000..cccc\n--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1 @@\n+index 1..2",
            "diff --git a/t.txt b/t.txt\nindex dddd..ffff 100644\n--- a/t.txt\n+++ b/t.txt\n@@ -1 +1 @@\n-a\n+b",
            "diff --git a/bad.png b/bad.png\nindex eeee..9999 100644\nBinary files a/bad.png and b/bad.png differ",
            "diff --git a/gone.txt b/gone.txt\ndeleted file mode 100644\nindex 1111..0000",
        ]
        .join("\n");
        output.extend(patch.as_bytes());
        let (records, rest) = raw_records(&output);
        assert_eq!(rest, patch.as_bytes());
        let side = |path: &str, mode: &str, oid: &str| Some(Side { path: path.into(), mode: mode.into(), oid: oid.into() });
        assert_eq!(
            changes(&records, &patch.into()),
            [
                // Only its mode changed: its contents are the old side's.
                Change { old: side("m.png", "100644", "aaaa"), new: side("m.png", "100755", "aaaa") },
                Change { old: side("r.txt", "100644", "bbbb"), new: side("moved.txt", "100644", "bbbb") },
                Change { old: None, new: side("n.txt", "100644", "cccc") },
                // The working tree's side: its id from the patch.
                Change { old: side("t.txt", "100644", "dddd"), new: side("t.txt", "100644", "ffff") },
                // Not UTF-8: the page cannot name it, so nothing is read for it.
                Change { old: None, new: None },
                Change { old: side("gone.txt", "100644", "1111"), new: None },
            ]
        );
    }

    #[test]
    fn a_change_of_type_is_two_files_and_a_conflict_none() {
        let mut output = b":100644 120000 aaaa 0000 T\0f\0:000000 000000 0000 0000 U\0c.txt\0".to_vec();
        output.extend(b":100644 100644 bbbb 0000 M\0p.png\0\0");
        let patch = [
            "diff --git a/f b/f\ndeleted file mode 100644\nindex aaaa..0000\n--- a/f\n+++ /dev/null",
            "diff --git a/f b/f\nnew file mode 120000\nindex 0000..cccc\n--- /dev/null\n+++ b/f",
            "diff --git a/p.png b/p.png\nindex bbbb..dddd 100644\nBinary files a/p.png and b/p.png differ",
        ]
        .join("\n");
        output.extend(patch.as_bytes());
        let (records, _) = raw_records(&output);
        let side = |path: &str, mode: &str, oid: &str| Some(Side { path: path.into(), mode: mode.into(), oid: oid.into() });
        assert_eq!(
            changes(&records, &patch.into()),
            [
                Change { old: side("f", "100644", "aaaa"), new: None },
                Change { old: None, new: side("f", "120000", "cccc") },
                // Still in step after both: the working tree's image keeps its id.
                Change { old: side("p.png", "100644", "bbbb"), new: side("p.png", "100644", "dddd") },
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_working_tree_file_is_read_only_through_folders_that_are_no_links() {
        let outside = TempDir::for_test("yin-outside-");
        let root = TempDir::for_test("yin-root-");
        std::fs::write(outside.0.join("secret.png"), "hidden").unwrap();
        std::fs::create_dir(root.0.join("images")).unwrap();
        std::fs::write(root.0.join("images/logo.png"), "logo").unwrap();
        std::os::unix::fs::symlink(&outside.0, root.0.join("linked")).unwrap();
        std::os::unix::fs::symlink(outside.0.join("secret.png"), root.0.join("images/link.png")).unwrap();
        let fifo = std::process::Command::new("mkfifo").arg(root.0.join("pipe.png")).status().unwrap();
        assert!(fifo.success());
        let read = |path: &str| {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut open_in_repo(&root.0, path)?, &mut bytes).map_err(|error| error.to_string())?;
            Ok::<_, String>(bytes)
        };
        assert_eq!(read("images/logo.png").unwrap(), b"logo");
        // Through a linked folder, a linked file, or a pipe, which would hold the read forever.
        for path in ["linked/secret.png", "images/link.png", "pipe.png", "images/../images/logo.png"] {
            assert!(read(path).is_err(), "{path} was read");
        }
    }

    #[test]
    fn paths() {
        assert!(safe_path("src/a.ts"));
        assert!(!safe_path("../etc/passwd"));
        assert!(!safe_path("/etc/passwd"));
        assert!(!safe_path(""));
    }

    /// Files touched but not changed, with none untracked: a diff of the files on disk refreshes
    /// the index it reads, and would write the repository's own back.
    #[tokio::test]
    async fn a_review_of_touched_files_leaves_the_index_as_it_was() {
        let root = TempDir::for_test("yin-touched-");
        let dir = &root.0;
        let run = |args: &[&str]| assert!(fixture::git(dir).args(args).status().unwrap().success(), "git {args:?}");
        let at = std::time::SystemTime::now() - Duration::from_secs(60);
        let names = ["a.txt", "b.txt", "c.txt"];
        run(&["init", "-q", "-b", "main"]);
        for name in names {
            std::fs::write(dir.join(name), name).unwrap();
            std::fs::File::options().write(true).open(dir.join(name)).unwrap().set_modified(at).unwrap();
        }
        run(&["add", "-A"]);
        run(&["commit", "-qm", "one"]);
        for name in names {
            let now = std::time::SystemTime::now();
            std::fs::File::options().write(true).open(dir.join(name)).unwrap().set_modified(now).unwrap();
        }
        let index = || {
            let path = dir.join(".git/index");
            (std::fs::read(&path).unwrap(), std::fs::metadata(&path).unwrap().modified().unwrap())
        };
        let before = index();
        for scope in [Scope::Uncommitted { base: None }, Scope::All { base: None }] {
            let moment = Moment::new(dir);
            moment.saw(look(dir).await.1.unwrap());
            assert!(moment.status().unwrap().untracked.is_empty());
            read_review(&moment, &scope).await.unwrap();
            assert!(index() == before, "{scope:?}");
        }
    }

    /// A file changed as the index was written, to the same size, differs in nothing Git looks at
    /// but when that was: it is in the review all the same, beside a file that is not tracked.
    #[tokio::test]
    async fn a_file_changed_as_the_index_was_written_is_in_the_review() {
        let root = TempDir::for_test("yin-racy-");
        let dir = &root.0;
        let run = |args: &[&str]| assert!(fixture::git(dir).args(args).status().unwrap().success(), "git {args:?}");
        let at = std::time::SystemTime::now() - Duration::from_secs(60);
        let write = |name: &str, text: &str| {
            std::fs::write(dir.join(name), text).unwrap();
            std::fs::File::options().write(true).open(dir.join(name)).unwrap().set_modified(at).unwrap();
        };
        run(&["init", "-q"]);
        // When else its inode changed is no matter here, as on a filesystem that does not say.
        run(&["config", "core.trustctime", "false"]);
        write("a.txt", "one\n");
        run(&["add", "-A"]);
        run(&["commit", "-qm", "one"]);
        std::fs::File::options().write(true).open(dir.join(".git/index")).unwrap().set_modified(at).unwrap();
        write("a.txt", "two\n");
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        let status = look(dir).await.1.unwrap();
        let index = worktree_index(dir, None, None, Some(&status)).await.unwrap();
        let (patch, _) = diff_with_changes(dir, &["HEAD", "--"], Some(&index)).await.unwrap();
        assert!(patch.to_string().contains("+two"), "{patch}");
        assert!(patch.to_string().contains("+new"), "{patch}");
        // Where there is no index, none is made: Git takes an empty one for damaged.
        assert!(copy_index(&dir.join("none"), &dir.join("made"), None).is_err());
        assert!(!dir.join("made").exists());
    }

    /// Written by several Gits, a diff is the one a single Git writes, to the byte; or none, where
    /// they could not say the same.
    #[tokio::test]
    async fn a_diff_written_in_parts_is_the_one_git_writes() {
        let root = TempDir::for_test("yin-parts-");
        let dir = root.0.as_path();
        let run = |args: &[&str]| assert!(fixture::git(dir).args(args).status().unwrap().success(), "git {args:?}");
        let write = |path: String, text: &[u8]| {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let text = |at: usize, end: &str| (0..20).map(|line| format!("{at} {line} {}\n", at * line)).collect::<String>() + end;
        run(&["init", "-q", "-b", "main"]);
        for at in 0..700 {
            write(format!("d{}/{}/f{at}.txt", at % 9, at % 4), text(at, "").as_bytes());
        }
        write("becomes".into(), b"a file\n");
        write("was/folder".into(), b"a folder\n");
        write("run.sh".into(), b"echo\n");
        run(&["add", "-A"]);
        run(&["commit", "-qm", "base"]);
        for at in 0..700 {
            let path = format!("d{}/{}/f{at}.txt", at % 9, at % 4);
            match at % 7 {
                0 => {}
                // Moved away, and changed as well or not.
                1 => {
                    write(format!("moved/{}/{at}.txt", at % 5), text(at, if at % 2 == 0 { "" } else { "more\n" }).as_bytes());
                    std::fs::remove_file(dir.join(path)).unwrap();
                }
                2 => std::fs::remove_file(dir.join(path)).unwrap(),
                3 => write(format!("d{}/{}/:(glob)*{at} é[x].txt", at % 9, at % 4), format!("new {at}\n").as_bytes()),
                4 => write(path, b"caf\xe9 \0"),
                5 => write(path, &[text(at, "").as_bytes(), b"caf\xe9\n"].concat()),
                _ => write(path, text(at, "end").as_bytes()),
            }
            if at == 350 {
                run(&["add", "-A"]);
                run(&["commit", "-qm", "half"]);
            }
        }
        std::fs::remove_file(dir.join("becomes")).unwrap();
        write("becomes/folder".into(), b"a file\n");
        std::fs::remove_dir_all(dir.join("was")).unwrap();
        write("was".into(), b"a folder\n");
        run(&["update-index", "--chmod=+x", "run.sh"]);

        let status = look(dir).await.1.unwrap();
        let scratch = worktree_index(dir, None, None, Some(&status)).await.unwrap();
        for (args, scratch) in [
            (vec!["main~1", "--"], Some(&scratch)),
            (vec!["HEAD", "--"], Some(&scratch)),
            (vec!["--cached", "HEAD", "--"], None),
            (vec!["HEAD~1", "HEAD", "--"], None),
            (vec!["HEAD", "HEAD", "--"], None),
        ] {
            let whole = diff(dir, &["--patch", "--unified=3"], &args, &[], scratch).await.unwrap();
            for most in [1, 2, 3, 6, 40] {
                let (mut parts, pieces) = diff_in_parts(dir, &args, scratch, most).await.expect("parts that add up").unwrap();
                parts.extend((!parts.is_empty()).then_some(0));
                parts.extend(pieces.iter().flat_map(|(output, start)| &output[*start..]));
                assert!(parts == whole, "{args:?} in {most}: {} bytes, not {}", parts.len(), whole.len());
            }
        }

        // A name Yin can't pass to Git as text is for one Git to read.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            std::fs::write(dir.join(std::ffi::OsStr::from_bytes(b"d0/\xff")), "x\n").unwrap();
            run(&["add", "-A"]);
            assert!(diff_in_parts(dir, &["--cached", "HEAD", "--"], None, 6).await.is_none());
        }
    }
}
