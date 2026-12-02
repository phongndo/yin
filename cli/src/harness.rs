//! What harness adapters (`cli/harness/`) share: reading the command as the
//! user typed it, choosing the repository, and Codex's prompt hook. Codex has
//! no commands that run code, so a hook answers `$yin` before the model and
//! `codex queue` brings the feedback back as the user's next message.
//!
//! Feedback is never only in flight: a file in Yin's vault (`vault.rs`), in the first place it
//! can be written, keeps it until an adapter says its harness took the message (`yin hook
//! delivered`), or Codex's next prompt carries it. With no place at all to keep it, it is printed
//! whole on stderr: the terminal, or under Codex its thread's log, which the next `$yin` clears.

use std::fs::TryLockError;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::git;
use crate::install::home_dir;
use crate::vault::{Kind, Vault};

/// Splits a command line like a shell would: quotes, backslashes and a leading `~`.
pub fn split(text: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut home = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(open) if c == open => quote = None,
            Some('"') if c == '\\' && matches!(chars.peek(), Some('"' | '\\')) => {
                word.get_or_insert_default().extend(chars.next());
            }
            Some(_) => word.get_or_insert_default().push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            // On Windows a backslash separates folders.
            None if c == '\\' && cfg!(not(windows)) => {
                word.get_or_insert_default().push(chars.next().ok_or("The command ends with a lone backslash.")?);
            }
            None if c.is_whitespace() => {
                words.extend(word.take().map(|word| if home { expand_home(word) } else { word }));
                home = false;
            }
            None => {
                home |= c == '~' && word.is_none();
                word.get_or_insert_default().push(c);
            }
        }
    }
    if quote.is_some() {
        return Err("The command has an unmatched quote.".into());
    }
    words.extend(word.map(|word| if home { expand_home(word) } else { word }));
    Ok(words)
}

fn expand_home(word: String) -> String {
    match word.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", home_dir().display()),
        _ => word,
    }
}

/// The repository a file or folder is in, for the one the agent last worked in: a relative path
/// is from `cwd`.
pub async fn repository_near(path: &str, cwd: &Path) -> Option<PathBuf> {
    let path = cwd.join(expand_home(path.to_string()));
    let directory = path.ancestors().find(|dir| dir.is_dir())?;
    git::find_root(directory).await.ok()
}

const RECEIPT: usize = 24;

/// Keeps feedback until it is delivered, under `receipt`, outside `root`, the repository it is
/// about; where, to tell the user. With nowhere to keep it, it is printed whole on stderr rather
/// than lost.
pub fn keep(receipt: &str, text: &str, root: &Path) -> Option<PathBuf> {
    match Vault::keep(Kind::Unsent, root, &format!("{receipt}.md"), text.as_bytes()) {
        Ok(file) => Some(file),
        Err(error) => {
            eprintln!("yin: could not keep the feedback ({error}). It was:\n{text}");
            None
        }
    }
}

/// The event an adapter sends on as the user's message: the feedback, the receipt that confirms
/// delivery, and where the feedback is kept until then.
pub fn receipt(text: &str, root: &Path) -> String {
    let receipt = crate::random_token(RECEIPT);
    let file = keep(&receipt, text, root);
    json!({ "event": "feedback", "receipt": receipt, "text": text.trim(), "file": file }).to_string()
}

/// The harness took the feedback a receipt names, wherever it was kept. Receipts are only
/// letters and digits, so none of them names a file elsewhere.
pub fn delivered(receipt: &str) {
    if receipt.len() == RECEIPT && receipt.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        for vault in Vault::existing(Kind::Unsent) {
            let _ = vault.remove(&format!("{receipt}.md"));
        }
    }
}

/// The arguments of a prompt that is a `$yin` command. Codex may write the
/// mention as a link to the skill: `[$yin](/path/SKILL.md)`.
fn yin_command(prompt: &str) -> Option<&str> {
    let prompt = prompt.trim();
    let rest = match prompt.strip_prefix("[$yin](") {
        Some(link) => link.split_once(')')?.1,
        None => prompt.strip_prefix("$yin")?,
    };
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// The file a Codex transcript last records as changed. Only applied edits are
/// recorded, under absolute paths.
fn last_changed(transcript: &str) -> Option<String> {
    transcript.lines().rev().filter(|line| line.contains("\"FileChange\"")).find_map(|line| {
        let entry: Value = serde_json::from_str(line).ok()?;
        let item = &entry["payload"]["item"];
        if entry["payload"]["type"] != "item_completed" || item["type"] != "FileChange" || item["status"] != "completed" {
            return None;
        }
        let (path, change) = item["changes"].as_object()?.iter().next_back()?;
        Some(change["move_path"].as_str().unwrap_or(path).to_string())
    })
}

/// A Codex thread's review log and what it keeps, in the vault its review may write in.
struct Codex {
    vault: Vault,
    thread: String,
}

/// Where a thread's review is, as the last of its events in its log says.
#[derive(Debug, PartialEq)]
enum Said {
    /// Nothing yet: it is starting, or never ran.
    Nothing,
    Open(String),
    /// Handing its feedback over: it is no longer open, and the next one waits for it.
    Finishing,
}

/// What a log says, from its last event: one review's log holds only its own.
fn said(log: &str) -> Said {
    let events = log.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok());
    events.fold(Said::Nothing, |said, event| match event["event"].as_str() {
        Some("open") => Said::Open(event["url"].as_str().unwrap_or_default().to_string()),
        Some("finishing") => Said::Finishing,
        _ => said,
    })
}

/// Whether Codex's name for a thread is one Yin names files by: nothing that leads elsewhere.
fn is_thread(thread: &str) -> bool {
    !thread.is_empty() && thread.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// The feedback kept for a thread, in any vault, oldest first: where each is, its name, its text.
fn kept(thread: &str) -> Vec<(Rc<Vault>, String, String)> {
    let prefix = format!("{thread}.");
    let mut kept: Vec<_> = Vault::existing(Kind::Codex)
        .into_iter()
        .map(Rc::new)
        .flat_map(|vault| {
            let names = vault.names().unwrap_or_default();
            names
                .into_iter()
                .filter(|name| name.starts_with(&prefix) && name.ends_with(".md"))
                .filter_map(|name| {
                    let text = String::from_utf8(vault.read(&name).ok()?).ok()?;
                    Some((vault.clone(), name, text))
                })
                .collect::<Vec<_>>()
        })
        .collect();
    kept.sort_by(|a, b| a.1.cmp(&b.1));
    kept
}

impl Codex {
    /// The thread's, for a review of `root`.
    fn new(thread: &str, root: &Path) -> Result<Self, String> {
        if !is_thread(thread) {
            return Err("Codex named the thread so that no file can be named for it.".into());
        }
        let vault = Vault::open(Kind::Codex, root).map_err(|error| format!("Yin has no folder for its review: {error}"))?;
        Ok(Codex { vault, thread: thread.into() })
    }

    /// The running review's stdout and stderr: its events, and why it failed. The review holds
    /// a lock on it for as long as it lives, so a dead one is never taken for open.
    fn log_name(&self) -> String {
        format!("{}.log", self.thread)
    }

    fn log(&self) -> String {
        self.vault.read(&self.log_name()).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_default()
    }

    fn said(&self) -> Said {
        said(&self.log())
    }

    /// The thread's review running with its log in another place, if one is.
    fn elsewhere(&self) -> Option<Codex> {
        Vault::existing(Kind::Codex).into_iter().filter(|vault| !vault.is(&self.vault)).find_map(|vault| {
            let file = vault.existing_file(&self.log_name()).ok()?;
            matches!(file.try_lock(), Err(TryLockError::WouldBlock)).then(|| Codex { vault, thread: self.thread.clone() })
        })
    }
}

/// Opens a review for a Codex thread and returns what to tell the user.
fn open_for_codex(thread: &str, typed: &str, input: &Value) -> Result<String, String> {
    let started = Instant::now();
    let waiting = || started.elapsed() < Duration::from_secs(15);
    let pause = || std::thread::sleep(Duration::from_millis(25));

    // The review's command, and what it will do, found as it will find it: its help, or why it
    // won't start, are said here; else its log is kept out of the repository it will review.
    let cwd = PathBuf::from(input["cwd"].as_str().unwrap_or("."));
    let mut args: Vec<String> = ["review", "--typed", typed, "--events", "--codex", thread].map(String::from).into();
    let transcript = input["transcript_path"].as_str().and_then(|path| crate::vault::read_path(Path::new(path), 1 << 30).ok());
    if let Some(file) = transcript.as_deref().map(String::from_utf8_lossy).as_deref().and_then(last_changed) {
        args.extend(["--near".into(), cwd.join(file).to_string_lossy().into_owned()]);
    }
    let root = match crate::starts(&args[1..], &cwd).map_err(|error| format!("yin: {error}"))? {
        crate::Starts::Help(text) => return Ok(text.into()),
        crate::Starts::Review(root) => root,
    };
    let codex = Codex::new(thread, &root)?;

    let log = codex.vault.append(&codex.log_name()).map_err(|error| error.to_string())?;
    loop {
        // Its own log's lock first, then a look at the thread's log in every other place: one
        // review open for the thread anywhere (of another repository, its log kept elsewhere) is
        // the one there is.
        let elsewhere = match log.try_lock() {
            Ok(()) => match codex.elsewhere() {
                None => break,
                Some(other) => {
                    let _ = log.unlock();
                    Some(other)
                }
            },
            Err(TryLockError::Error(error)) => return Err(error.to_string()),
            Err(TryLockError::WouldBlock) => None,
        };
        match elsewhere.as_ref().unwrap_or(&codex).said() {
            Said::Open(url) => {
                crate::reopen(&url);
                return Ok(format!("Yin is already open at {url}"));
            }
            Said::Finishing if !waiting() => {
                return Err("The last review is still handing its feedback to Codex. Try again in a moment.".into());
            }
            _ if !waiting() => return Err("Yin is already opening.".into()),
            _ => {}
        }
        pause();
    }
    log.set_len(0).map_err(|error| error.to_string())?;

    let mut command = Command::new(std::env::current_exe().map_err(|error| error.to_string())?);
    command.args(&args);
    // The lock goes with the file to the review, which writes its events and its errors there.
    let out = log.try_clone().map_err(|error| error.to_string())?;
    command.current_dir(&cwd).stdin(Stdio::null()).stdout(out).stderr(log);
    // The review outlives this hook, whose process group Codex may end.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    while waiting() {
        match codex.said() {
            Said::Open(url) => return Ok(format!("Yin is open at {url}")),
            // Opened, and finished with, between two looks.
            Said::Finishing => return Ok("Yin opened, and the review has already finished.".into()),
            Said::Nothing => {}
        }
        if child.try_wait().ok().flatten().is_some() {
            let log = codex.log();
            // Its reasons, not its events.
            let error: Vec<_> = log.lines().filter(|line| serde_json::from_str::<Value>(line).is_err()).collect();
            return Err(error.join("\n").trim().to_string());
        }
        pause();
    }
    let _ = child.kill();
    Err("yin: the review did not open.".into())
}

/// Codex's UserPromptSubmit hook. It sees every prompt, so anything that is not
/// `$yin` passes through untouched, with any feedback kept for it.
// Codex reads the hook's answer on stdout: there it is the result, not news for a person.
#[allow(clippy::print_stdout)]
pub fn codex_hook() {
    let mut text = String::new();
    let _ = std::io::stdin().read_to_string(&mut text);
    let Ok(input) = serde_json::from_str::<Value>(&text) else { return };
    let thread = input["session_id"].as_str().unwrap_or_default();
    if !is_thread(thread) {
        return;
    }
    if let Some(typed) = yin_command(input["prompt"].as_str().unwrap_or_default()) {
        let reason = open_for_codex(thread, typed, &input).unwrap_or_else(|error| error);
        println!("{}", json!({ "decision": "block", "reason": reason }));
        return;
    }
    let kept = kept(thread);
    if kept.is_empty() {
        return;
    }
    let texts: Vec<_> = kept.iter().map(|(_, _, text)| text.as_str()).collect();
    let output = json!({ "hookEventName": "UserPromptSubmit", "additionalContext": texts.join("\n\n") });
    let output = json!({ "hookSpecificOutput": output });
    let mut stdout = std::io::stdout().lock();
    if writeln!(stdout, "{output}").and_then(|()| stdout.flush()).is_ok() {
        kept.iter().for_each(|(vault, name, _)| drop(vault.remove(name)));
    }
}

/// How long `codex queue` may take before the feedback is kept for the next prompt instead.
const QUEUE_LIMIT: Duration = Duration::from_secs(20);

/// Ends a Codex review of `root`: its feedback, if any, becomes the thread's next message, or is
/// kept where the next prompt finds it, in any place it can be. The review has said `finishing`
/// in its log (its stdout) already.
pub fn finish_codex(thread: &str, feedback: Option<&str>, root: &Path) {
    let Some(feedback) = feedback else { return };
    let queued = Command::new("codex")
        .args(["queue", "--thread", thread, &format!("--message={feedback}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok_and(|mut child| crate::finished_within(&mut child, QUEUE_LIMIT).is_some_and(|status| status.success()));
    if queued {
        return;
    }
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
    // Never only in flight: printed whole, into the thread's log, where no place would keep it.
    if let Err(why) = Vault::keep(Kind::Codex, root, &format!("{thread}.{now:020}.md"), feedback.as_bytes()) {
        eprintln!("yin: could not keep the feedback for Codex ({why}). It was:\n{feedback}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_says_where_its_review_is_by_its_last_event() {
        assert_eq!(said(""), Said::Nothing);
        assert_eq!(said("starting\n"), Said::Nothing);
        let open = r#"{"event":"open","url":"http://a"}"#;
        assert_eq!(said(&format!("{open}\nwarning: x\n")), Said::Open("http://a".into()));
        // Finishing, it is open no more, though its link is still in the log.
        assert_eq!(said(&format!("{open}\n{{\"event\":\"finishing\"}}\n")), Said::Finishing);
    }

    #[test]
    fn splits_like_a_shell() {
        let words = |text| split(text).unwrap();
        assert_eq!(words(r#"--base main "my repo"/a 'b c'"#), ["--base", "main", "my repo/a", "b c"]);
        assert_eq!(words("  "), Vec::<String>::new());
        assert_eq!(words("''"), [""]);
        assert_eq!(words(r#""a \"b\" \n" '\'"#), [r#"a "b" \n"#, r"\"]);
        let home = home_dir().display().to_string();
        assert_eq!(words("~/x a~ '~/y'"), [format!("{home}/x"), "a~".into(), "~/y".into()]);
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_escapes() {
        assert_eq!(split(r"my\ repo \'").unwrap(), ["my repo", "'"]);
        assert!(split(r"repo\").is_err());
    }

    #[test]
    fn an_unmatched_quote_is_an_error() {
        assert!(split("'my repo").is_err());
        assert!(split("say \"hi").is_err());
    }

    #[test]
    fn only_a_leading_yin_mention_is_the_command() {
        assert_eq!(yin_command("$yin"), Some(""));
        assert_eq!(yin_command(" $yin --base main "), Some("--base main"));
        assert_eq!(yin_command("[$yin](/s/SKILL.md) ../x"), Some("../x"));
        assert_eq!(yin_command("$yinyang"), None);
        assert_eq!(yin_command("run $yin"), None);
    }

    #[test]
    fn finds_the_last_applied_edit() {
        let change = |status: &str, changes: &str| {
            format!(
                r#"{{"payload":{{"type":"item_completed","item":{{"type":"FileChange","status":"{status}","changes":{changes}}}}}}}"#
            )
        };
        let transcript = [
            change("completed", r#"{"/a/x.rs":{"type":"update","move_path":null},"/b/c d.rs":{"type":"delete"}}"#),
            change("failed", r#"{"/failed/x.rs":{"type":"add"}}"#),
            r#"{"payload":{"type":"message","text":"*** Update File: /quoted/x.rs, \"FileChange\""}}"#.into(),
        ]
        .join("\n");
        assert_eq!(last_changed(&transcript).as_deref(), Some("/b/c d.rs"));
        let moved = change("completed", r#"{"/a/x.rs":{"type":"update","move_path":"/c/y.rs"}}"#);
        assert_eq!(last_changed(&moved).as_deref(), Some("/c/y.rs"));
        assert_eq!(last_changed("nothing"), None);
    }
}
