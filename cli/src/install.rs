//! Adds `/yin` to the supported agent harnesses on this machine (Claude Code,
//! Codex, Pi, Oh My Pi, OpenCode 2, Amp and Hermes) that the user picks, each
//! opening reviews without a model turn. Those left out are remembered, so an
//! install or update without questions leaves them out again. Codex's
//! hooks.json is the only shared file changed, by one entry.
//!
//! Everything runs `~/.local/bin/yin`, by its full path: a harness may have
//! been started without the user's PATH. That file is a link where a package
//! manager keeps a path to its current version, so the manager's upgrades reach
//! every harness. After an upgrade the next review brings the files up to date
//! (`refresh`), but only those still as Yin wrote them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::channel::{self, Channel};
use crate::server::state_dir;
#[cfg(unix)]
use crate::slot::Slot;

const DESCRIPTION: &str = "Review the current changes in Yin, a browser diff viewer, then act on the feedback.";

const WHERE: &str = "Pick the repository first. Use the directory the user names in the arguments; otherwise the Git repository you have been working in during this conversation; otherwise the current directory. Pass it as the first argument whenever it is not the current directory. If none of these is a Git repository, ask the user which one to review instead of running the command.";

const LINK: &str = "The command first prints `Yin is open at <url>` on stderr. When no browser opens on the user's screen, as over SSH or on a remote machine, read that line and give the user the URL; it opens on any of their devices on Tailscale.";

const OUTCOMES: &str = "Then act on its stdout:

- Comments: address every one now, answering those that are only questions without changing code for them, then say what you did for each, by number.
- No comments: say in one sentence that the review passed, and stop.
- Closed without feedback: say so in one sentence and stop. Closing is not approval.
- If the command was cut off by a timeout, say so and run it again. The new review starts empty; the tab of the old one can still copy its comments.";

const OPTIONS: &str = "Arguments: a directory to review, `--base <ref>` to compare against another branch, `--uncommitted` or `--staged` to narrow the change, `--local` to keep the page off the tailnet. Run the command yourself; never ask the user to.";

/// The installed binary as a shell word.
fn yin() -> String {
    let path = bin_path().display().to_string();
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    if path.chars().all(plain) { path } else { format!("'{}'", path.replace('\'', r"'\''")) }
}

fn skill() -> String {
    let command = format!("{} review $ARGUMENTS", yin());
    format!(
        "---
name: yin
description: {DESCRIPTION}
disable-model-invocation: true
---

# Yin

{WHERE}

Run `{command}` in the foreground and wait for it to finish. It opens the diff in the browser and blocks until the user finishes, which can take a long time: use the longest timeout your shell tool allows, or none.

{LINK}

{OUTCOMES}

Yin serves the page from a local port. In a sandboxed shell (Codex), run the command with escalated permissions, since a sandbox that blocks local ports makes it fail at once.

{OPTIONS}
"
    )
}

// A one-shot Claude session needs a foreground tool call to stay alive until feedback arrives.
fn claude_skill() -> String {
    let bin = yin();
    format!(
        "---
name: yin
description: {DESCRIPTION}
allowed-tools: Bash({bin}:*)
disable-model-invocation: true
---

{WHERE}

Run `{bin} review $ARGUMENTS` with the Bash tool in the foreground with its longest timeout. If Bash backgrounds the command, wait for that task's output before ending your turn.

{LINK}

{OUTCOMES}

{OPTIONS}
"
    )
}

fn adapter(source: &str) -> String {
    let bin = serde_json::to_string(&bin_path().to_string_lossy()).unwrap_or_else(|_| "\"yin\"".into());
    source.replace(ADAPTER_YIN, &format!("const YIN = {bin};"))
}

const ADAPTER_YIN: &str = "const YIN = \"yin\"; // install writes the binary's full path here";

fn python_adapter(source: &str) -> String {
    let bin = serde_json::to_string(&bin_path().to_string_lossy()).unwrap_or_else(|_| "\"yin\"".into());
    source.replace(PYTHON_YIN, &format!("YIN = {bin}"))
}

const PYTHON_YIN: &str = "YIN = \"yin\"  # install writes the binary's full path here";

pub struct Target {
    /// The harness that reads it.
    pub harness: &'static str,
    /// Its name in `--only` and `--without`.
    pub slug: &'static str,
    /// The folder that shows this harness is installed.
    pub home: PathBuf,
    /// What the user types.
    pub command: &'static str,
    pub files: Vec<(PathBuf, String)>,
    /// Where earlier versions installed this; removed so it isn't offered twice.
    pub replaces: Vec<PathBuf>,
}

fn env_dir(name: &str, fallback: PathBuf) -> PathBuf {
    std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from).unwrap_or(fallback)
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// Oh My Pi interprets PI_CONFIG_DIR relative to home, even with a leading slash.
fn omp_agent_dir(home: &Path) -> Option<PathBuf> {
    let config = env_dir("PI_CONFIG_DIR", ".omp".into());
    let mut root = home.to_path_buf();
    for part in config.components() {
        match part {
            std::path::Component::Normal(name) => root.push(name),
            std::path::Component::ParentDir => {
                root.pop();
            }
            _ => {}
        }
    }
    let profile = std::env::var("OMP_PROFILE").or_else(|_| std::env::var("PI_PROFILE")).unwrap_or_default();
    let profile = profile.trim();
    if profile.is_empty() || profile == "default" {
        return Some(env_dir("PI_CODING_AGENT_DIR", root.join("agent")));
    }
    // A named profile is a single directory, never a path supplied to join().
    if !profile.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        || !profile.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
        || profile.len() > 64
        || profile.ends_with('.')
    {
        return None;
    }
    Some(root.join("profiles").join(profile).join("agent"))
}

pub fn targets(home: &Path) -> Vec<Target> {
    let xdg = env_dir("XDG_CONFIG_HOME", home.join(".config"));
    let claude = env_dir("CLAUDE_CONFIG_DIR", home.join(".claude"));
    let codex = env_dir("CODEX_HOME", home.join(".codex"));
    let pi = env_dir("PI_CODING_AGENT_DIR", home.join(".pi/agent"));
    let amp = xdg.join("amp");
    let hermes = env_dir("HERMES_HOME", home.join(".hermes"));
    let mut list = vec![
        Target {
            harness: "Claude Code",
            slug: "claude",
            home: claude.clone(),
            command: "/yin",
            files: vec![
                (claude.join("skills/yin/skills/yin/SKILL.md"), claude_skill()),
                (claude.join("skills/yin/.claude-plugin/plugin.json"), include_str!("../harness/claude/plugin.json").into()),
                (claude.join("skills/yin/hooks/hooks.json"), include_str!("../harness/claude/hooks.json").into()),
                (claude.join("skills/yin/hooks/register.ts"), adapter(include_str!("../harness/claude/register.ts"))),
            ],
            replaces: vec![claude.join("skills/yin/SKILL.md")],
        },
        Target {
            harness: "Codex",
            slug: "codex",
            home: codex,
            command: "$yin",
            files: vec![(home.join(".agents/skills/yin/SKILL.md"), skill())],
            replaces: vec![],
        },
        Target {
            harness: "Pi",
            slug: "pi",
            home: pi.clone(),
            command: "/yin",
            files: vec![(pi.join("extensions/yin.ts"), adapter(include_str!("../harness/pi.ts")))],
            replaces: vec![pi.join("prompts/yin.md")],
        },
    ];
    if let Some(omp) = omp_agent_dir(home).filter(|dir| *dir != pi) {
        list.push(Target {
            harness: "Oh My Pi",
            slug: "omp",
            home: omp.clone(),
            command: "/yin",
            files: vec![(omp.join("extensions/yin.ts"), adapter(include_str!("../harness/pi.ts")))],
            replaces: vec![],
        });
    }
    list.extend([
        Target {
            harness: "OpenCode",
            slug: "opencode",
            home: xdg.join("opencode"),
            command: "/yin",
            files: vec![(xdg.join("opencode/plugins/yin.ts"), adapter(include_str!("../harness/opencode.ts")))],
            replaces: vec![xdg.join("opencode/commands/yin.md")],
        },
        Target {
            harness: "Amp",
            slug: "amp",
            home: amp.clone(),
            command: "/yin",
            files: vec![(amp.join("plugins/yin.ts"), adapter(include_str!("../harness/amp.ts")))],
            replaces: vec![],
        },
        Target {
            harness: "Hermes",
            slug: "hermes",
            home: hermes.clone(),
            command: "/yin",
            files: vec![
                (hermes.join("plugins/yin/plugin.yaml"), include_str!("../harness/hermes/plugin.yaml").into()),
                (hermes.join("plugins/yin/__init__.py"), python_adapter(include_str!("../harness/hermes/__init__.py"))),
            ],
            replaces: vec![],
        },
    ]);
    list
}

/// Files earlier versions wrote for harnesses Yin no longer sets up,
/// removed on uninstall when still untouched.
fn retired(home: &Path) -> Vec<PathBuf> {
    vec![home.join(".gemini/commands/yin.toml"), home.join(".cursor/commands/yin.md"), home.join(".factory/commands/yin.md")]
}

/// The command Codex runs for every prompt. Codex trusts this exact line once,
/// so it must not change between versions.
fn codex_command() -> String {
    format!("'{}'{CODEX_HOOK}", bin_path().display().to_string().replace('\'', r"'\''"))
}

const CODEX_HOOK: &str = " hook codex";

/// What stays where Yin's hook was, when the user's follow it in its group.
const CODEX_PLACEHOLDER: &str = "true # where Yin's hook was; it keeps the trust in those after it";

fn codex_hooks_file() -> PathBuf {
    env_dir("CODEX_HOME", home_dir().join(".codex")).join("hooks.json")
}

/// Whether a hook is Yin's, wherever its binary was installed.
fn is_yin_hook(handler: &Value) -> bool {
    if handler["command"] == CODEX_PLACEHOLDER {
        return true;
    }
    let command = handler["command"].as_str().and_then(|command| command.strip_suffix(CODEX_HOOK));
    let name = command.and_then(|bin| Path::new(bin.trim_matches('\'')).file_name());
    name.is_some_and(|name| name == "yin" || name == "yin.exe")
}

/// Codex's hooks with Yin's added or removed, or None when nothing changes.
/// Other hooks keep their place: Codex remembers trust by position. So removing
/// Yin's leaves an empty group or a placeholder where others follow, and
/// adding it reuses one.
fn codex_hooks(text: &str, install: bool) -> Result<Option<String>, String> {
    let before: Value =
        if text.trim().is_empty() { json!({}) } else { serde_json::from_str(text).map_err(|error| error.to_string())? };
    let groups = before["hooks"]["UserPromptSubmit"].as_array();
    let had = groups.into_iter().flatten().filter_map(|group| group["hooks"].as_array()).flatten().any(is_yin_hook);
    if !had && !install {
        return Ok(None);
    }
    let mut root = before.clone();
    let hooks = root.as_object_mut().ok_or("not an object")?.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or("hooks is not an object")?;
    let groups = hooks.entry("UserPromptSubmit").or_insert_with(|| json!([]));
    let groups = groups.as_array_mut().ok_or("UserPromptSubmit is not a list")?;

    let empty = json!({ "hooks": [] });
    // The first one stays, pointed at this binary; any other is a leftover.
    let first = groups
        .iter()
        .enumerate()
        .find_map(|(index, group)| Some((index, group["hooks"].as_array()?.iter().position(is_yin_hook)?)));
    for (index, group) in groups.iter_mut().enumerate() {
        let Some(handlers) = group["hooks"].as_array_mut() else { continue };
        for at in (0..handlers.len()).rev() {
            let followed = at + 1 < handlers.len();
            if !is_yin_hook(&handlers[at]) || (install && Some((index, at)) == first) {
                continue;
            }
            if followed {
                handlers[at]["command"] = CODEX_PLACEHOLDER.into();
            } else {
                handlers.remove(at);
            }
        }
        if let Some((_, at)) = first.filter(|(group, _)| install && *group == index) {
            handlers[at]["command"] = codex_command().into();
        }
    }
    let missing = install && first.is_none();
    if missing {
        let group = json!({ "hooks": [{ "type": "command", "command": codex_command(), "timeout": 30 }] });
        match groups.iter_mut().find(|group| **group == empty) {
            Some(place) => *place = group,
            None => groups.push(group),
        }
    }
    while had && groups.last() == Some(&empty) {
        groups.pop();
    }
    if groups.is_empty() {
        hooks.shift_remove("UserPromptSubmit");
    }
    if root == before {
        return Ok(None);
    }
    serde_json::to_string_pretty(&root).map(|text| Some(text + "\n")).map_err(|error| error.to_string())
}

/// Adds or removes Codex's hook, and returns whether that changed anything.
fn update_codex(install: bool, dry_run: bool) -> Result<bool, String> {
    let file = codex_hooks_file();
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", tilde(&file))),
    };
    let updated = codex_hooks(&text, install).map_err(|error| format!("{}: {error}", tilde(&file)))?;
    if let Some(updated) = updated.as_ref().filter(|_| !dry_run) {
        // With nothing else in it, the file goes too.
        if !install && updated == "{\n  \"hooks\": {}\n}\n" && !file.is_symlink() {
            std::fs::remove_file(&file).map_err(|error| format!("{}: {error}", tilde(&file)))?;
            return Ok(true);
        }
        replace_file(&file, updated).map_err(|error| format!("{}: {error}", tilde(&file)))?;
    }
    Ok(updated.is_some())
}

/// Replaces a file in one step, so a failure leaves the old one whole. A link
/// stays a link and the file keeps its permissions.
fn replace_file(file: &Path, text: &str) -> std::io::Result<()> {
    let file = real_path(file);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = file.with_extension(format!("{}.tmp", crate::random_token(12)));
    let replaced = File::create_new(&temporary)
        .and_then(|mut new| new.write_all(text.as_bytes()))
        .and_then(|()| match std::fs::metadata(&file) {
            Ok(old) => std::fs::set_permissions(&temporary, old.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| std::fs::rename(&temporary, &file));
    if replaced.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    replaced
}

pub fn bin_path() -> PathBuf {
    let dir = env_dir("YIN_BIN_DIR", home_dir().join(".local/bin"));
    dir.join(if cfg!(windows) { "yin.exe" } else { "yin" })
}

/// Whether an earlier Yin, which kept no record, wrote a file: its name is in
/// every one whose content has ever changed.
fn is_ours(file: &Path) -> bool {
    std::fs::read_to_string(file).is_ok_and(|text| text.contains("yin"))
}

/// Whether what is at a path is the user's: never Yin's, or edited since.
fn is_theirs(target: &Target, file: &Path, content: &str, written: &Written) -> bool {
    match (std::fs::read(file), written.get(file)) {
        (Ok(now), _) if now == content.as_bytes() => false,
        (Ok(now), Some(recorded)) => hash(now) != *recorded,
        // Only adapters shipped before ownership records existed can have an unrecorded predecessor.
        (Ok(_), None) => {
            let legacy = match target.harness {
                // A custom PI_CODING_AGENT_DIR can be Oh My Pi's active profile as well.
                "Pi" => target.home == home_dir().join(".pi/agent") || omp_agent_dir(&home_dir()).as_ref() != Some(&target.home),
                "Claude Code" | "Codex" | "OpenCode" => true,
                _ => false,
            };
            !legacy || !is_ours(file)
        }
        (Err(_), _) if file.is_symlink() => true,
        (Err(error), _) => !matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory),
    }
}

/// Whether an earlier Yin wrote a file and the user hasn't edited it since.
fn is_ours_untouched(file: &Path, written: &Written) -> bool {
    match (std::fs::read(file), written.get(file)) {
        (Ok(now), Some(recorded)) => hash(now) == *recorded,
        (Ok(_), None) => is_ours(file),
        (Err(_), _) => false,
    }
}

/// Skills and bundled plugins live in a folder of their own; drop it once empty.
fn prune_yin_dirs(file: &Path) {
    let owned = file.ancestors().skip(1).filter(|dir| dir.ends_with("skills/yin") || dir.ends_with("plugins/yin")).last();
    for dir in file.ancestors().skip(1).take_while(|dir| owned.is_some_and(|owned| dir.starts_with(owned))) {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Remove this module's PEP 3147 caches, including optimized bytecode (PEP 488).
fn prune_python_cache(module: &Path) {
    let cache = module.with_file_name("__pycache__");
    if cache.is_symlink() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&cache) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(tag) = name.to_str().and_then(|n| n.strip_prefix("__init__.")?.strip_suffix(".pyc")) else { continue };
        let tag = match tag.split_once(".opt-") {
            Some((tag, opt)) if !opt.is_empty() && opt.bytes().all(|c| c.is_ascii_alphanumeric()) => tag,
            _ => tag,
        };
        let version = tag
            .strip_prefix("cpython-")
            .map(|v| v.strip_suffix('t').unwrap_or(v))
            .or_else(|| tag.strip_prefix("pypy")?.split_once("-pp").map(|(_, abi)| abi));
        if version.is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let _ = std::fs::remove_dir(cache);
}

/// The user's own file where one of Yin's would go.
fn taken<'a>(target: &'a Target, written: &Written) -> Option<&'a Path> {
    let file = target.files.iter().find(|(file, content)| is_theirs(target, file, content, written));
    // Something of theirs in the folder Yin would fill counts too.
    let beside = target.replaces.iter().find(|old| {
        old.parent().is_some_and(|dir| target.files.iter().any(|(file, _)| file.starts_with(dir)))
            && old.exists()
            && !is_ours_untouched(old, written)
    });
    file.map(|(file, _)| file.as_path()).or(beside.map(PathBuf::as_path))
}

/// Whether a path is free for the binary: nothing is there, or a Yin is.
fn holds_yin(bin: &Path) -> bool {
    match std::fs::read(bin) {
        Ok(bytes) => bytes.windows(crate::ABOUT.len()).any(|part| part == crate::ABOUT.as_bytes()),
        // A link whose package manager has gone.
        Err(_) => match std::fs::read_link(bin) {
            Ok(to) => to.file_name() == bin.file_name(),
            Err(_) => !bin.exists(),
        },
    }
}

/// One install, refresh or uninstall at a time, for as long as the file is held.
fn lock_file() -> std::io::Result<File> {
    std::fs::create_dir_all(state_dir())?;
    File::options().create(true).append(true).open(lock_path())
}

fn lock_path() -> PathBuf {
    state_dir().join("install.lock")
}

fn tilde(path: &Path) -> String {
    match path.strip_prefix(home_dir()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// How the installed binary comes to be where everything runs it.
#[derive(Debug, PartialEq)]
enum Placement {
    Kept,
    Linked(PathBuf),
    Copied(PathBuf),
}

/// `me` is this binary's real path.
fn placement(me: &Path, bin: &Path) -> Placement {
    if bin.canonicalize().is_ok_and(|real| real == me) {
        return Placement::Kept;
    }
    match channel::of(me).stable(me) {
        Some(stable) => Placement::Linked(stable),
        // Releases are self-contained, so a copy outlives even `nix run`.
        None => Placement::Copied(me.to_path_buf()),
    }
}

#[cfg(unix)]
fn link(to: &Path, at: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(to, at)
}

#[cfg(not(unix))]
fn link(to: &Path, at: &Path) -> std::io::Result<()> {
    copy(to, at)
}

fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    #[cfg(unix)]
    std::fs::set_permissions(to, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    Ok(())
}

/// Puts the binary in place beside the old one, then renames: a running yin
/// keeps its file, and the path is never missing.
fn place_binary(placement: &Placement, bin: &Path) -> std::io::Result<()> {
    if *placement == Placement::Kept {
        return Ok(());
    }
    if let Some(parent) = bin.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = bin.with_extension(format!("{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&temporary);
    let placed = match placement {
        Placement::Linked(to) => link(to, &temporary),
        Placement::Copied(from) => copy(from, &temporary),
        Placement::Kept => Ok(()),
    };
    let placed = placed.and_then(|()| std::fs::rename(&temporary, bin));
    if placed.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    placed
}

/// What Yin wrote where, by the file's hash, so `refresh` can tell its own
/// files from ones the user has edited.
type Written = BTreeMap<PathBuf, String>;

/// What `install` did, for the commands that come after it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    files: Written,
    /// Where the binary was copied from, when it isn't a link.
    copied_from: Option<PathBuf>,
    /// Harnesses the user chose to leave out, by slug, so a later install or
    /// update does not set them up again.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    declined: BTreeSet<String>,
}

fn record_file() -> PathBuf {
    state_dir().join("installed.json")
}

fn load_record() -> Record {
    std::fs::read(record_file()).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

fn record_text(record: &Record) -> String {
    serde_json::to_string_pretty(record).unwrap_or_default() + "\n"
}

fn save_record(record: &Record) -> Result<(), String> {
    let file = record_file();
    replace_file(&file, &record_text(record)).map_err(|error| format!("Could not write {}: {error}", tilde(&file)))
}

/// Where the installed binary was copied from, if it was.
pub fn copied_from() -> Option<PathBuf> {
    load_record().copied_from
}

fn hash(text: impl AsRef<[u8]>) -> String {
    Sha256::digest(text).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Writes a target's files, leaving those already right alone.
fn write_files(target: &Target, written: &mut Written) -> Result<(), String> {
    for (file, content) in &target.files {
        if std::fs::read_to_string(file).ok().as_ref() != Some(content) {
            replace_file(file, content).map_err(|error| format!("{}: {error}", tilde(file)))?;
        }
        written.insert(file.clone(), hash(content));
    }
    Ok(())
}

/// After an upgrade, brings the files that `install` wrote up to date. Files the
/// user changed or removed stay that way, and the repository under review is
/// never written to, even when it holds the user's harness settings.
#[cfg(unix)]
pub fn refresh(repository: &Path) {
    let me = std::env::current_exe().and_then(std::fs::canonicalize);
    if !me.is_ok_and(|me| bin_path().canonicalize().is_ok_and(|bin| bin == me)) {
        return;
    }
    let before = load_record();
    if before.files.is_empty() {
        return;
    }
    let slot = |file: &Path| Slot::open(&real_path(file), repository);
    let (Ok(lock), Ok(kept)) = (slot(&lock_path()), slot(&record_file())) else { return };
    let Ok(lock) = lock.file() else { return };
    // Another review or install is at it.
    if lock.try_lock().is_err() {
        return;
    }
    let mut record = load_record();
    let before = record.clone();
    // A harness left out is not brought up to date, whatever of Yin's is left there.
    let chosen: Vec<_> = targets(&home_dir()).into_iter().filter(|target| !record.declined.contains(target.slug)).collect();
    refresh_targets(&chosen, repository, &mut record.files);
    if record != before
        && let Err(error) = kept.replace(&record_text(&record))
    {
        eprintln!("yin: {}: {error}", tilde(&record_file()));
    }
}

#[cfg(not(unix))]
pub fn refresh(_repository: &Path) {}

/// Where a file is or would be, following links in the folders that exist.
fn real_path(file: &Path) -> PathBuf {
    let (real, rest) = file
        .ancestors()
        .find_map(|dir| Some((dir.canonicalize().ok()?, file.strip_prefix(dir).ok()?)))
        .unwrap_or_else(|| (file.to_path_buf(), Path::new("")));
    if rest.as_os_str().is_empty() { real } else { real.join(rest) }
}

#[cfg(unix)]
fn refresh_targets(targets: &[Target], repository: &Path, written: &mut Written) {
    for target in targets {
        // What is read and what is written are in the same folder, whatever its path does meanwhile.
        let slots: std::io::Result<Vec<_>> =
            target.files.iter().map(|(file, content)| Ok((file, Slot::open(&real_path(file), repository)?, content))).collect();
        let Ok(slots) = slots else { continue };
        let replaced: Vec<_> = target
            .replaces
            .iter()
            .filter_map(|file| Some((file, written.get(file)?.clone(), Slot::open(file, repository).ok()?)))
            .collect();
        // All of a target's files or none: they belong to one version.
        let untouched = slots.iter().all(|(file, slot, _)| match (slot.read(), written.get(*file)) {
            (Ok(now), Some(recorded)) => hash(now) == *recorded,
            (Err(error), None) => error.kind() == ErrorKind::NotFound,
            _ => false,
        });
        let installed = slots.iter().any(|(file, ..)| written.contains_key(*file));
        let obsolete = |(_, recorded, slot): &(&PathBuf, String, Slot)| slot.read().is_ok_and(|now| hash(now) == *recorded);
        let stale = slots.iter().any(|(_, slot, content)| slot.read().ok().as_deref() != Some(content.as_bytes()))
            || replaced.iter().any(obsolete);
        if !(installed && untouched && stale) {
            continue;
        }
        let mut ok = true;
        for (file, slot, content) in slots {
            if let Err(error) = slot.replace(content) {
                eprintln!("yin: {}: {error}", tilde(file));
                ok = false;
                break;
            }
            written.insert(file.clone(), hash(content));
        }
        if !ok {
            continue;
        }
        for (file, _, slot) in replaced.into_iter().filter(obsolete) {
            if let Err(error) = slot.remove() {
                eprintln!("yin: {}: {error}", tilde(file));
                continue;
            }
            written.remove(file);
        }
    }
}

/// How setting a harness up went, and what to say about it.
#[derive(Clone)]
enum Setup {
    Done(String),
    /// The user's own file is there.
    Skipped(String),
    Failed(String),
}

fn install_target(target: &Target, dry_run: bool, written: &mut Written) -> Setup {
    if let Some(file) = taken(target, written) {
        return Setup::Skipped(format!("kept your own {}; move it and run this again for Yin's", tilde(file)));
    }
    match write_target(target, dry_run, written) {
        Ok(text) => Setup::Done(text),
        Err(error) => Setup::Failed(error),
    }
}

fn write_target(target: &Target, dry_run: bool, written: &mut Written) -> Result<String, String> {
    let old: Vec<_> = target.replaces.iter().filter(|old| old.exists()).collect();
    let mut theirs = None;
    if !dry_run {
        write_files(target, written)?;
    }
    for file in old {
        if is_ours_untouched(file, written) {
            if !dry_run {
                std::fs::remove_file(file).map_err(|error| format!("{}: {error}", tilde(file)))?;
                prune_yin_dirs(file);
                written.remove(file);
            }
        } else if theirs.is_none() {
            theirs = Some(file);
        }
    }
    Ok(match theirs {
        Some(old) => format!("{}   ({} isn't Yin's and may run instead)", target.command, tilde(old)),
        None => target.command.into(),
    })
}

/// What `yin install` was asked to do.
#[derive(Default)]
pub struct Request {
    /// Every harness Yin knows, found or not.
    all: bool,
    dry_run: bool,
    /// Never ask, as when `yin update` runs it.
    yes: bool,
    only: Option<Vec<String>>,
    none: bool,
    with: Vec<String>,
    without: Vec<String>,
}

pub const INSTALL_HELP: &str = "Usage: yin install [--only | --with | --without <harnesses>] [--all | --none] [--yes] [--dry-run]

Puts yin in ~/.local/bin and adds /yin to the agent harnesses on this machine.
At a terminal it asks which ones; harnesses you leave out stay out when you
install or update again, until you name them.

  --only <list>      Set up only these, e.g. --only claude,codex
  --with <list>      Add these to the ones set up
  --without <list>   Leave these out
  --all              Every harness Yin knows, found or not
  --none             No harness: just the yin command
  -y, --yes          Don't ask; use the last choice
  --dry-run          Say what would change, and change nothing

Harnesses: claude, codex, pi, omp, opencode, amp, hermes";

pub fn parse_install(args: &[String]) -> Result<Request, String> {
    let mut request = Request::default();
    let mut iter = args.iter();
    let names = |value: Option<&String>, flag: &str| -> Result<Vec<String>, String> {
        let value = value.ok_or(format!("{flag} needs a list of harnesses, such as claude,codex."))?;
        Ok(value.split(',').map(|name| name.trim().to_ascii_lowercase()).filter(|name| !name.is_empty()).collect())
    };
    while let Some(arg) = iter.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let switch = |on: &mut bool| match &inline {
            Some(_) => Err(format!("{flag} takes no value.")),
            None => {
                *on = true;
                Ok(())
            }
        };
        match flag {
            "--all" => switch(&mut request.all)?,
            "--dry-run" => switch(&mut request.dry_run)?,
            "-y" | "--yes" => switch(&mut request.yes)?,
            "--none" => switch(&mut request.none)?,
            _ => {}
        }
        let mut value = || inline.clone().or_else(|| iter.next().cloned());
        match flag {
            "--all" | "--dry-run" | "-y" | "--yes" | "--none" => {}
            "--only" => request.only.get_or_insert_default().extend(names(value().as_ref(), "--only")?),
            "--with" => request.with.extend(names(value().as_ref(), "--with")?),
            "--without" => request.without.extend(names(value().as_ref(), "--without")?),
            other => return Err(format!("Unknown option {other} for install. See: yin install --help")),
        }
    }
    if [request.all, request.only.is_some(), request.none].into_iter().filter(|on| *on).count() > 1 {
        return Err("Pass one of --all, --only and --none.".into());
    }
    if request.none {
        request.only = Some(Vec::new());
    }
    Ok(request)
}

/// Every harness Yin knows, by slug, including one `targets` leaves out here.
const HARNESSES: [(&str, &str); 7] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("pi", "Pi"),
    ("omp", "Oh My Pi"),
    ("opencode", "OpenCode"),
    ("amp", "Amp"),
    ("hermes", "Hermes"),
];

/// The slug of the harness a name means: its slug, or its name in any case,
/// with dashes or without spaces.
fn slug_of(name: &str) -> Result<&'static str, String> {
    let squash = |text: &str| text.to_ascii_lowercase().replace([' ', '-', '_'], "");
    let found = HARNESSES.iter().find(|(slug, harness)| *slug == name || squash(harness) == squash(name));
    found.map(|(slug, _)| *slug).ok_or_else(|| {
        let slugs: Vec<_> = HARNESSES.iter().map(|(slug, _)| *slug).collect();
        format!("No harness called {name}. Choose from: {}.", slugs.join(", "))
    })
}

/// Which harnesses to set up, and which the user has now declined, by slug.
struct Selection {
    selected: BTreeSet<&'static str>,
    declined: BTreeSet<String>,
}

/// None when the person quits the question.
fn choose(targets: &[Target], request: &Request, declined: &BTreeSet<String>) -> Result<Option<Selection>, String> {
    let named = |names: &[String]| names.iter().map(|name| slug_of(name)).collect::<Result<BTreeSet<_>, _>>();
    // Only Oh My Pi can be missing: when its folder is Pi's, or its profile is no name.
    let here = |slugs: BTreeSet<&'static str>| match slugs.iter().find(|slug| !targets.iter().any(|t| t.slug == **slug)) {
        Some(_) => Err("Oh My Pi has no folder of its own here: it is Pi's, or OMP_PROFILE is not a valid name.".to_string()),
        None => Ok(slugs),
    };
    let with = here(named(&request.with)?)?;
    let without = named(&request.without)?;
    if let Some(both) = with.intersection(&without).next() {
        return Err(format!("{both} is in both --with and --without."));
    }
    let found: BTreeSet<&'static str> = targets.iter().filter(|target| target.home.exists()).map(|target| target.slug).collect();
    let mut declined = declined.clone();
    let mut selected: BTreeSet<&'static str> = if request.all {
        declined.clear();
        targets.iter().map(|target| target.slug).collect()
    } else if let Some(only) = &request.only {
        let only = here(named(only)?)?;
        declined.extend(found.difference(&only).map(|slug| slug.to_string()));
        only
    } else {
        found.iter().filter(|slug| !declined.contains(**slug)).copied().collect()
    };
    selected.extend(&with);
    for slug in &without {
        selected.remove(slug);
        declined.insert(slug.to_string());
    }
    let ask = !request.yes
        && !request.dry_run
        && !request.all
        && request.only.is_none()
        && with.is_empty()
        && without.is_empty()
        && !found.is_empty()
        && crate::prompt::interactive();
    if ask {
        let shown: Vec<_> = targets.iter().filter(|target| found.contains(target.slug)).collect();
        let mut choices: Vec<_> = shown
            .iter()
            .map(|target| crate::prompt::Choice {
                label: target.harness.into(),
                detail: format!("{:5} {}", target.command, tilde(&target.home)),
                on: selected.contains(target.slug),
            })
            .collect();
        let question =
            format!("Set up Yin {} in which agents? With none, run yin in a repository to review it yourself.", crate::VERSION);
        if crate::prompt::pick(&question, &mut choices).is_none() {
            return Ok(None);
        }
        eprintln!();
        for (target, choice) in shown.iter().zip(&choices) {
            if choice.on {
                selected.insert(target.slug);
                declined.remove(target.slug);
            } else {
                selected.remove(target.slug);
                declined.insert(target.slug.into());
            }
        }
    }
    for slug in &selected {
        declined.remove(*slug);
    }
    Ok(Some(Selection { selected, declined }))
}

pub fn install(request: &Request) -> Result<(), String> {
    let me = std::env::current_exe().and_then(std::fs::canonicalize).map_err(|error| error.to_string())?;
    let bin = bin_path();
    if !holds_yin(&bin) {
        return Err(format!("{} is another program. Move it, or set YIN_BIN_DIR to install elsewhere.", tilde(&bin)));
    }
    let dry_run = request.dry_run;
    let all = targets(&home_dir());
    // Asked before anything is held or written: the person may take a while, or quit.
    let Some(Selection { selected, declined }) = choose(&all, request, &load_record().declined)? else {
        eprintln!("Nothing changed.");
        return Ok(());
    };
    let locked = if dry_run { None } else { Some(lock_file().and_then(|file| file.lock().map(|()| file))) };
    let _lock = locked.transpose().map_err(|error| format!("Could not write {}: {error}", tilde(&state_dir())))?;
    // The binary first, so nothing ever points at one that isn't there.
    let placement = placement(&me, &bin);
    if !dry_run {
        place_binary(&placement, &bin).map_err(|error| format!("Could not write {}: {error}", tilde(&bin)))?;
    }

    let mut record = load_record();
    record.declined = declined;
    match &placement {
        Placement::Kept => {}
        Placement::Linked(_) => record.copied_from = None,
        Placement::Copied(from) => record.copied_from = Some(from.clone()),
    }
    let mut rows = Vec::new();
    let mut files = Vec::new();
    let mut unremoved = 0;
    for target in all {
        if !selected.contains(target.slug) {
            let found = target.home.exists();
            // Declined with its folder gone: its files may be elsewhere, as Codex's skill is.
            if !found && !record.declined.contains(target.slug) {
                continue;
            }
            match leave_out(&target, dry_run, &mut record.files) {
                Some(setup) => {
                    unremoved += usize::from(matches!(setup, Setup::Failed(_)));
                    rows.push((target.harness, setup));
                }
                None if found => rows.push((target.harness, Setup::Skipped("left out".into()))),
                None => {}
            }
            continue;
        }
        let first = target.files.first().is_some_and(|(file, _)| !record.files.contains_key(file));
        let mut setup = install_target(&target, dry_run, &mut record.files);
        if matches!(setup, Setup::Done(_)) {
            files.extend(target.files.iter().map(|(file, _)| file.clone()));
        }
        // The hook opens reviews without the skill, so it goes in either way.
        if target.harness == "Codex" {
            let hook = update_codex(true, dry_run);
            files.extend(matches!(hook, Ok(true)).then(codex_hooks_file));
            let note = "trust the hook when Codex asks";
            setup = match (setup, hook) {
                (Setup::Done(text), Ok(true)) => Setup::Done(format!("{text}   {note}")),
                (Setup::Skipped(text), Ok(true)) => Setup::Done(format!("{}   {note}; {text}", target.command)),
                (setup, Ok(_)) => setup,
                (Setup::Failed(text), Err(error)) => Setup::Failed(format!("{text}; {error}")),
                (_, Err(error)) => Setup::Failed(error),
            };
        } else if target.harness == "Hermes"
            && first
            && let Setup::Done(text) = setup
        {
            setup = Setup::Done(format!("{text}   run `hermes plugins enable yin`"));
        }
        rows.push((target.harness, setup));
    }
    let saved = if dry_run { Ok(()) } else { save_record(&record) };
    report(&rows, &files, &placement, dry_run, selected.is_empty());
    let failed = rows.iter().filter(|(_, setup)| matches!(setup, Setup::Failed(_))).count() - unremoved;
    let mut errors = Vec::new();
    if failed > 0 {
        errors.push(format!("could not set up {failed} of {} harnesses", selected.len()));
    }
    if unremoved > 0 {
        errors.push(format!("could not remove Yin from {unremoved} left out"));
    }
    if errors.is_empty() { saved } else { Err(errors.join("; ")) }
}

/// Whether a file is exactly as Yin wrote it: what it writes now, or what the
/// record says it wrote. Never a guess from what the file says.
fn is_as_written(file: &Path, content: &str, written: &Written) -> bool {
    std::fs::read(file)
        .is_ok_and(|now| now == content.as_bytes() || written.get(file).is_some_and(|recorded| hash(&now) == *recorded))
}

/// A harness the user left out: what Yin wrote for it goes, and theirs stays.
/// The user is keeping Yin, so only files certainly its own go, unlike in
/// `uninstall`. None when there is nothing of Yin's to remove.
fn leave_out(target: &Target, dry_run: bool, written: &mut Written) -> Option<Setup> {
    let ours = target.files.iter().any(|(file, content)| is_as_written(file, content, written));
    let old: Vec<_> =
        target.replaces.iter().filter(|old| written.contains_key(*old) && is_ours_untouched(old, written)).collect();
    let hooked = target.harness == "Codex"
        && std::fs::read_to_string(codex_hooks_file()).is_ok_and(|text| matches!(codex_hooks(&text, false), Ok(Some(_))));
    if !ours && old.is_empty() && !hooked {
        return None;
    }
    if dry_run {
        return Some(Setup::Skipped("left out; would remove Yin's files".into()));
    }
    let mut removed = remove_target(target, written, true, &mut |_| {});
    for file in old {
        removed = removed.and_then(|kept| {
            std::fs::remove_file(file).map_err(|error| format!("{}: {error}", tilde(file)))?;
            prune_yin_dirs(file);
            written.remove(file);
            Ok(kept)
        });
    }
    let unhooked = if target.harness == "Codex" { update_codex(false, false).map(|_| ()) } else { Ok(()) };
    Some(match (removed, unhooked) {
        (Ok(kept), Ok(())) if kept.is_empty() => Setup::Skipped("left out; removed".into()),
        (Ok(kept), Ok(())) => Setup::Skipped(format!("left out; kept your own {}", tilde(&kept[0]))),
        (Err(error), _) | (_, Err(error)) => Setup::Failed(error),
    })
}

/// Removes the files Yin wrote for a harness and returns those it kept: the
/// user's own, or edited since. `exact` keeps any not exactly as Yin wrote it,
/// even one an earlier Yin may have written.
fn remove_target(
    target: &Target,
    written: &mut Written,
    exact: bool,
    removed: &mut dyn FnMut(&Path),
) -> Result<Vec<PathBuf>, String> {
    let mut kept = Vec::new();
    for (file, content) in target.files.iter().filter(|(file, _)| file.exists()).rev() {
        let theirs = if exact { !is_as_written(file, content, written) } else { is_theirs(target, file, content, written) };
        if theirs {
            kept.push(file.clone());
            continue;
        }
        std::fs::remove_file(file).map_err(|error| format!("{}: {error}", tilde(file)))?;
        written.remove(file);
        removed(file);
        if target.harness == "Hermes" && file.ends_with("__init__.py") {
            prune_python_cache(file);
        }
        prune_yin_dirs(file);
    }
    Ok(kept)
}

fn report(rows: &[(&str, Setup)], files: &[PathBuf], placement: &Placement, dry_run: bool, none_selected: bool) {
    let bin = tilde(&bin_path());
    let verb = if dry_run { "Would install" } else { "Installed" };
    eprintln!("{verb} Yin {}", crate::VERSION);
    eprintln!();
    let width = rows.iter().map(|(harness, _)| harness.len()).max().unwrap_or(0);
    for (harness, setup) in rows {
        let (mark, text) = match setup {
            Setup::Done(text) => ("✓", text),
            Setup::Skipped(text) => ("-", text),
            Setup::Failed(text) => ("✗", text),
        };
        eprintln!("  {mark} {harness:width$}   {text}");
    }
    if dry_run {
        eprintln!();
        match placement {
            Placement::Kept => {}
            Placement::Linked(to) => eprintln!("  {bin} -> {}", tilde(to)),
            Placement::Copied(from) => eprintln!("  {bin}, copied from {}", tilde(from)),
        }
        files.iter().for_each(|file| eprintln!("  {}", tilde(file)));
        return;
    }
    let alone = "run yin in a repository to review its changes yourself";
    if rows.is_empty() {
        let known: Vec<_> = targets(&home_dir()).into_iter().map(|target| target.harness).collect();
        eprintln!("No agent harness found. Yin works with {}.", known.join(", "));
        eprintln!("Install one, then run: {} install", yin());
        eprintln!("Until then, {alone}.");
    } else if rows.iter().any(|(_, setup)| matches!(setup, Setup::Done(_))) {
        eprintln!();
        eprintln!("Restart any open session, then type the command to review its changes.");
        eprintln!("Without an agent, {alone}.");
    } else if none_selected && !rows.iter().any(|(_, setup)| matches!(setup, Setup::Failed(_))) {
        eprintln!();
        eprintln!("No agent has Yin. {}; run yin install to add one.", alone[..1].to_uppercase() + &alone[1..]);
    }
    let dir = bin_path().parent().map(Path::to_path_buf).unwrap_or_default();
    if !std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|entry| entry == dir) {
        let path = tilde(&dir);
        if rows.iter().any(|(_, setup)| matches!(setup, Setup::Done(_))) {
            eprintln!("Your harnesses need nothing more. To run yin yourself, add {path} to your PATH.");
        } else {
            eprintln!("To run yin, add {path} to your PATH.");
        }
    }
}

/// Where each harness stands, for `yin status`.
fn standing(target: &Target, record: &Record) -> (&'static str, String) {
    let found = target.home.exists();
    let recorded = target.files.iter().any(|(file, _)| record.files.contains_key(file));
    if record.declined.contains(target.slug) && (found || recorded) {
        return ("-", format!("left out; add it with: yin install --with {}", target.slug));
    }
    if !found && !recorded {
        return (" ", "not found".into());
    }
    if let Some(file) =
        target.files.iter().find(|(file, content)| file.exists() && is_theirs(target, file, content, &record.files))
    {
        return ("-", format!("{}   your own {} runs instead", target.command, tilde(&file.0)));
    }
    let current = target.files.iter().all(|(file, content)| std::fs::read(file).is_ok_and(|now| now == content.as_bytes()));
    if current {
        return ("✓", target.command.into());
    }
    if recorded && target.files.iter().any(|(file, _)| file.exists()) {
        return ("✓", format!("{}   older files; the next review or yin install updates them", target.command));
    }
    ("✗", "not set up; run yin install".into())
}

pub fn status() -> Result<(), String> {
    let bin = bin_path();
    let record = load_record();
    let real = bin.canonicalize();
    let how = match real.as_ref().map(|real| channel::of(real)) {
        Ok(Channel::Homebrew { .. }) => "Homebrew",
        Ok(Channel::Mise { .. }) => "mise",
        Ok(Channel::Nix) => "Nix",
        Ok(Channel::Unmanaged) => match record.copied_from.as_ref().map(|from| channel::of(from)) {
            Some(Channel::Homebrew { .. }) => "a copy from Homebrew",
            Some(Channel::Mise { .. }) => "a copy from mise",
            Some(Channel::Nix) => "a copy from Nix",
            _ => "the install script, npm or a build",
        },
        Err(_) => "",
    };
    println!("Yin {} is running from {}", crate::VERSION, tilde(&std::env::current_exe().unwrap_or_default()));
    match (holds_yin(&bin), &real) {
        (true, Ok(_)) => println!("Installed at {} ({how})", tilde(&bin)),
        (false, _) => println!("{} is another program", tilde(&bin)),
        (true, Err(_)) => println!("Not installed; run yin install"),
    }
    println!();
    let targets = targets(&home_dir());
    let width = targets.iter().map(|target| target.harness.len()).max().unwrap_or(0);
    for target in &targets {
        let (mark, text) = standing(target, &record);
        println!("  {mark} {:width$}   {text}", target.harness);
    }
    let dir = bin.parent().map(Path::to_path_buf).unwrap_or_default();
    if !std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).any(|entry| entry == dir) {
        println!();
        println!("{} is not on your PATH; your harnesses don't need it to be.", tilde(&dir));
    }
    Ok(())
}

pub fn uninstall() -> Result<(), String> {
    let remove = |file: &Path| {
        std::fs::remove_file(file).map_err(|error| format!("{}: {error}", tilde(file)))?;
        eprintln!("removed  {}", tilde(file));
        Ok::<_, String>(())
    };
    let lock = lock_file().and_then(|file| file.lock().map(|()| file));
    let _lock = lock.map_err(|error| format!("{}: {error}", tilde(&state_dir())))?;
    let mut written = load_record().files;
    let home = home_dir();
    let mut obsolete = retired(&home);
    for target in targets(&home) {
        obsolete.extend(target.replaces.iter().cloned());
        let kept = remove_target(&target, &mut written, false, &mut |file| eprintln!("removed  {}", tilde(file)))?;
        kept.iter().for_each(|file| eprintln!("kept     {}  (yours, or edited)", tilde(file)));
    }
    for file in obsolete.into_iter().filter(|file| file.exists()) {
        if is_ours_untouched(&file, &written) {
            remove(&file)?;
            prune_yin_dirs(&file);
        } else if written.contains_key(&file) {
            eprintln!("kept     {}  (yours, or edited)", tilde(&file));
        }
    }
    if codex_hooks_file().exists() {
        match update_codex(false, false) {
            Ok(true) => eprintln!("removed  a hook from {}", tilde(&codex_hooks_file())),
            Ok(false) => {}
            Err(error) => eprintln!("skipped  {error}"),
        }
    }
    // Keep the original hashes for everything left behind, including retired
    // commands, edited symlinks and adapters installed under another profile.
    written.retain(|file, _| {
        !matches!(std::fs::symlink_metadata(file), Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
    });
    if !written.is_empty() {
        save_record(&Record { files: written, ..Record::default() })?;
    } else if record_file().exists() {
        remove(&record_file())?;
    }
    let bin = bin_path();
    // Read before the link to it goes.
    let channel = bin.canonicalize().map(|real| channel::of(&real));
    if !holds_yin(&bin) {
        eprintln!("kept     {}  (another program)", tilde(&bin));
        return Ok(());
    }
    if bin.exists() || bin.is_symlink() {
        remove(&bin)?;
    }
    match channel {
        Ok(Channel::Homebrew { formula, .. }) => eprintln!("Remove the rest with: brew uninstall {formula}"),
        Ok(Channel::Mise { .. }) => eprintln!("Remove the rest with: mise unuse -g github:phongndo/yin"),
        Ok(Channel::Nix) => eprintln!("Remove the rest from your Nix profile or flake."),
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_harness_runs_yin_review() {
        for target in targets(Path::new("/home/test")) {
            let command = format!("{} review", yin());
            let runs = |content: &str| content.contains(&command) || content.contains("yin review");
            assert!(target.files.iter().any(|(_, content)| runs(content)), "{}", target.harness);
        }
    }

    #[test]
    fn adapters_know_the_binary() {
        let sources: Vec<_> = targets(Path::new("/home/test")).into_iter().flat_map(|target| target.files).collect();
        let ts: Vec<_> = sources.iter().filter(|(file, _)| file.extension().is_some_and(|e| e == "ts")).collect();
        assert_eq!(ts.len(), 5);
        for (file, content) in ts {
            assert!(content.contains(&format!("const YIN = {:?};", bin_path())), "{}", file.display());
            assert!(!content.contains(ADAPTER_YIN), "{}", file.display());
        }
        let py: Vec<_> = sources.iter().filter(|(file, _)| file.extension().is_some_and(|e| e == "py")).collect();
        assert_eq!(py.len(), 1);
        for (file, content) in py {
            assert!(content.contains(&format!("YIN = {:?}", bin_path())), "{}", file.display());
            assert!(!content.contains(PYTHON_YIN), "{}", file.display());
        }
    }

    #[test]
    fn codex_hooks_keep_everything_else_in_place() {
        let before = r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"z"}]}],"SessionStart":[]},"a":1}"#;
        let added = codex_hooks(before, true).unwrap().unwrap();
        let value: Value = serde_json::from_str(&added).unwrap();
        assert_eq!(value["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"], "z");
        assert_eq!(value["hooks"]["UserPromptSubmit"][1]["hooks"][0]["command"], codex_command());
        assert!(codex_hooks(&added, true).unwrap().is_none());
        let removed: Value = serde_json::from_str(&codex_hooks(&added, false).unwrap().unwrap()).unwrap();
        assert_eq!(removed.to_string(), before);
        let fresh = codex_hooks("", true).unwrap().unwrap();
        assert_eq!(codex_hooks(&fresh, false).unwrap().unwrap(), "{\n  \"hooks\": {}\n}\n");
        assert!(codex_hooks("[]", true).is_err());
    }

    /// The commands of every UserPromptSubmit group, in order.
    fn commands(text: &str) -> Vec<Vec<String>> {
        let value: Value = serde_json::from_str(text).unwrap();
        let groups = value["hooks"]["UserPromptSubmit"].as_array().unwrap().iter();
        groups
            .map(|group| group["hooks"].as_array().unwrap().iter().map(|h| h["command"].as_str().unwrap().into()).collect())
            .collect()
    }

    #[test]
    fn removing_the_codex_hook_moves_no_other() {
        let before =
            r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"command":"'/old/yin' hook codex"}]},{"hooks":[{"command":"z"}]}]}}"#;
        let removed = codex_hooks(before, false).unwrap().unwrap();
        assert_eq!(commands(&removed), [vec![], vec!["z".to_string()]]);
        assert!(codex_hooks(&removed, false).unwrap().is_none());
        assert_eq!(commands(&codex_hooks(&removed, true).unwrap().unwrap()), [[codex_command()], ["z".into()]]);
    }

    #[test]
    fn one_codex_hook_however_often_the_binary_moves() {
        let before = r#"{"hooks":{"UserPromptSubmit":[
            {"hooks":[{"command":"'/a/yin' hook codex"},{"command":"z"}]},
            {"hooks":[{"command":"'/b/yin' hook codex"}]}]}}"#;
        let installed = codex_hooks(before, true).unwrap().unwrap();
        assert_eq!(commands(&installed), [[codex_command(), "z".into()]]);
        // z's place in its group is part of what Codex trusts.
        let removed = codex_hooks(&installed, false).unwrap().unwrap();
        assert_eq!(commands(&removed), [[CODEX_PLACEHOLDER, "z"]]);
        assert!(codex_hooks(&removed, false).unwrap().is_none());
        assert_eq!(codex_hooks(&removed, true).unwrap().unwrap(), installed);
        let last = r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"command":"z"},{"command":"'/a/yin' hook codex"}]}]}}"#;
        assert_eq!(commands(&codex_hooks(last, false).unwrap().unwrap()), [["z"]]);
        let theirs = r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"command":"not-yin hook codex"}]}]}}"#;
        assert!(codex_hooks(theirs, false).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_file_keeps_its_link_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("yin-replace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (real, link) = (dir.join("real.json"), dir.join("link.json"));
        std::fs::write(&real, "old").unwrap();
        std::fs::set_permissions(&real, PermissionsExt::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        replace_file(&link, "new").unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(std::fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yin-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn target(files: &[(&Path, &str)]) -> Target {
        Target {
            harness: "",
            slug: "",
            home: PathBuf::new(),
            command: "/yin",
            files: files.iter().map(|(file, text)| (file.to_path_buf(), text.to_string())).collect(),
            replaces: vec![],
        }
    }

    #[test]
    fn refresh_updates_only_what_yin_wrote() {
        let dir = scratch("refresh");
        let (file, added, old, mine) = (dir.join("a/yin.ts"), dir.join("a/new.ts"), dir.join("a/old.md"), dir.join("b/yin.md"));
        let mut written = Written::new();
        write_files(&target(&[(&file, "old"), (&old, "old")]), &mut written).unwrap();
        write_files(&target(&[(&mine, "old")]), &mut written).unwrap();
        std::fs::write(&mine, "edited").unwrap();

        let elsewhere = dir.join("repo");
        std::fs::create_dir(&elsewhere).unwrap();
        let mut updated = target(&[(&file, "new"), (&added, "new")]);
        updated.replaces = vec![old.clone()];
        let newer = [updated, target(&[(&mine, "new")])];
        refresh_targets(&newer, &elsewhere, &mut written);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&added).unwrap(), "new");
        assert!(!old.exists());
        assert!(!written.contains_key(&old));
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "edited");

        // Removed by the user, or never installed.
        std::fs::remove_file(&file).unwrap();
        refresh_targets(&[target(&[(&file, "newer"), (&added, "newer")])], &elsewhere, &mut written);
        refresh_targets(&[target(&[(&dir.join("c/yin.md"), "new")])], &elsewhere, &mut written);
        assert!(!file.exists() && !dir.join("c").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refresh_never_writes_to_the_reviewed_repository() {
        let dir = scratch("refresh-inside");
        let (repository, config) = (dir.join("dotfiles"), dir.join("config"));
        std::fs::create_dir_all(&repository).unwrap();
        std::os::unix::fs::symlink(&repository, &config).unwrap();
        let (inside, linked) = (repository.join("a.ts"), config.join("b.ts"));
        let mut written = Written::new();
        for file in [&inside, &linked] {
            write_files(&target(&[(file, "old")]), &mut written).unwrap();
            refresh_targets(&[target(&[(file, "new")])], &repository, &mut written);
            assert_eq!(std::fs::read_to_string(file).unwrap(), "old");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refresh_leaves_a_symlinked_obsolete_file_and_its_target_alone() {
        let dir = scratch("refresh-obsolete-link");
        let repository = dir.join("reviewed");
        std::fs::create_dir(&repository).unwrap();
        let (active, obsolete, dotfile) = (dir.join("adapter"), dir.join("old"), dir.join("dotfile"));
        std::fs::write(&dotfile, "old").unwrap();
        std::os::unix::fs::symlink(&dotfile, &obsolete).unwrap();
        let mut written = Written::new();
        write_files(&target(&[(&active, "old"), (&obsolete, "old")]), &mut written).unwrap();
        let mut updated = target(&[(&active, "new")]);
        updated.replaces.push(obsolete.clone());
        refresh_targets(&[updated], &repository, &mut written);
        assert_eq!(std::fs::read_to_string(active).unwrap(), "new");
        assert!(obsolete.is_symlink());
        assert_eq!(std::fs::read_to_string(dotfile).unwrap(), "old");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_binary_is_linked_to_its_manager_or_copied() {
        let dir = scratch("place");
        let bin = dir.join("bin/yin");
        let cellar = dir.join("Cellar/yin/0.1.0/bin/yin");
        std::fs::create_dir_all(cellar.parent().unwrap()).unwrap();
        std::fs::create_dir_all(dir.join("opt")).unwrap();
        std::fs::write(&cellar, "managed").unwrap();
        let built = dir.join("built");
        std::fs::write(&built, "built").unwrap();
        std::os::unix::fs::symlink(dir.join("Cellar/yin/0.1.0"), dir.join("opt/yin")).unwrap();

        let copied = placement(&built, &bin);
        assert_eq!(copied, Placement::Copied(built.clone()));
        place_binary(&copied, &bin).unwrap();
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), "built");
        assert_eq!(placement(&bin, &bin), Placement::Kept);

        let linked = placement(&cellar, &bin);
        assert_eq!(linked, Placement::Linked(dir.join("opt/yin/bin/yin")));
        place_binary(&linked, &bin).unwrap();
        assert_eq!(std::fs::read_link(&bin).unwrap(), dir.join("opt/yin/bin/yin"));
        assert_eq!(placement(&cellar, &bin), Placement::Kept);

        // Replacing the link leaves what it led to alone.
        place_binary(&copied, &bin).unwrap();
        assert!(!bin.is_symlink());
        assert_eq!(std::fs::read_to_string(&cellar).unwrap(), "managed");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
