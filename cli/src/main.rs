//! `yin review` opens the change in the browser and prints the reviewer's
//! feedback on stdout. Everything meant for a human goes to stderr, so stdout
//! carries only the result the agent acts on. A person can run it too, with no
//! agent: the feedback is then theirs to paste wherever they like.
//!
//! Every harness adapter (`cli/harness/`) runs it the same way, as
//! `yin review --typed <what the user typed> --events [--near <file>]`, and reads
//! one JSON event per line on stdout: `open` with the link to show, then exactly
//! one of `feedback` (to send as the user's message, then confirm with
//! `yin hook delivered <receipt>`), `passed` or `closed`. `/yin help` is a single
//! `help` event with the text to show. A failure is a non-zero exit with its
//! reason on stderr.

// stdout is the agent's input: nothing prints there by accident. What does is allowed where it
// is written, and `review` writes its result through a lock of its own.
#![deny(clippy::print_stdout)]

mod changes;
mod channel;
mod clipboard;
mod feedback;
mod forge;
mod git;
mod github;
mod gitlab;
mod harness;
mod history;
mod index;
mod install;
mod jj;
mod moment;
mod parts;
mod paths;
mod presence;
mod prompt;
mod protocol;
mod server;
#[cfg(unix)]
mod slot;
mod stack;
mod tailnet;
mod update;
mod vault;

use std::io::{IsTerminal, Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};

use protocol::Scope;
use serde_json::json;
use server::Outcome;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// In every build, so `install` can tell a Yin from another program.
pub const ABOUT: &str = "a browser diff review loop for coding agents";

fn help() -> String {
    format!(
        "yin {VERSION}: {ABOUT}

Usage:
  yin [review] [directory] [options]   Review a repository's changes in the browser
  yin install                          Add /yin to your agents; asks which at a terminal
  yin status                           Show what is installed where
  yin update [--check]                 Update Yin, however it was installed
  yin uninstall                        Remove what install wrote

Run yin in a repository to review it yourself, or type /yin in an agent to have
it act on your comments. `yin <command> --help` says more about each.
"
    )
}

const REVIEW_HELP: &str = "Usage: yin [review] [directory] [what to review] [--copy] [--remote | --local] [--no-open]

Opens the change in the browser and waits. By default it shows everything a
pull request would: the branch since it left its base, plus uncommitted and
untracked files. When you press Finish, the feedback is printed on stdout as
Markdown, ready for an agent, and yin exits.

What to review, instead of that:
  --base <ref>    Compare against this branch or commit (a revset in Jujutsu)
  --uncommitted   Only what isn't committed (the working copy in Jujutsu)
  --staged        Only what is staged
  --commit <rev>  One commit
  --change <rev>  In Jujutsu, one change or a run of them (a::b, trunk()..@); also -r
  --last <n>      The last n commits
  --pr <number>   An open pull request (GitHub) or merge request (GitLab)

  --copy          Also copy the feedback, to paste into any agent
  --local         Keep the page on 127.0.0.1
  --remote        Serve it on your tailnet too, or fail without Tailscale
  --no-open       Print the link without opening a browser

On a machine signed in to Tailscale, the page is also served on its tailnet
address, and the link printed opens on any of your devices there.

Environment:
  YIN_BROWSER   Program that opens the page; \"none\" prints the URL only.
  YIN_PORT      Port to listen on instead of a random one.
  YIN_REMOTE    1 or 0: --remote or --local, unless one is passed.";

/// What `/yin --help` shows in an agent, which passes on what was typed after the command.
const AGENT_HELP: &str = "/yin [directory] [what] reviews the agent's changes in the browser ($yin in Codex).
By default it shows everything a pull request would: the branch, plus uncommitted and untracked files.

  uncommitted   Only what isn't committed
  staged        Only what is staged
  base <ref>    Compare against this branch or commit
  commit <rev>  One commit
  change <rev>  In Jujutsu, one change or a run of them (a::b)
  last <n>      The last n commits
  pr <number>   An open pull request or merge request
  local         Keep the page on this machine, off your tailnet
  remote        Serve it on your tailnet too, or fail without Tailscale

A folder named like one of these is ./name. Each also works as --name.";

const UNINSTALL_HELP: &str = "Usage: yin uninstall

Removes yin from ~/.local/bin and what install wrote for your agents. Files you
made or edited stay.";

const STATUS_HELP: &str = "Usage: yin status

Says which Yin is installed, how, and whether each agent harness has it.";

const COMMANDS: [&str; 6] = ["review", "install", "status", "update", "uninstall", "help"];

/// The command a mistyped word was probably meant to be.
fn meant(word: &str) -> Option<&'static str> {
    let distance = |a: &str, b: &str| {
        let b: Vec<char> = b.chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.chars().enumerate() {
            let mut previous = row[0];
            row[0] = i + 1;
            for (j, y) in b.iter().enumerate() {
                let next = (row[j] + 1).min(row[j + 1] + 1).min(previous + usize::from(x != *y));
                previous = row[j + 1];
                row[j + 1] = next;
            }
        }
        row[b.len()]
    };
    let word = word.to_ascii_lowercase();
    COMMANDS.into_iter().filter(|command| distance(&word, command) <= 2).min_by_key(|command| distance(&word, command))
}

/// Random letters and digits from the system's random source.
pub fn random_token(length: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut bytes = vec![0u8; length];
    let filled = std::fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut bytes)).is_ok();
    if !filled {
        // No /dev/urandom (Windows): hash what differs between runs.
        use sha2::{Digest, Sha256};
        let seed = format!("{:?}{}{:p}", std::time::SystemTime::now(), std::process::id(), &bytes);
        bytes = Sha256::digest(seed.as_bytes()).iter().cycle().take(length).copied().collect();
    }
    bytes.iter().map(|byte| ALPHABET[*byte as usize % ALPHABET.len()] as char).collect()
}

/// How a review ended: on its own, or stopped by a signal, with the code a shell expects of it.
enum Ended {
    Done,
    Interrupted(u8),
}

/// Ctrl-C, the terminal closing, or a harness ending the review: the code to exit with. Each is
/// returned from rather than left to end the process, so what Yin made for the review goes too;
/// only once the review has an await to stop at, so not while it runs `codex queue` or a
/// clipboard tool.
async fn stopped() -> u8 {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let (Ok(mut term), Ok(mut hangup)) = (signal(SignalKind::terminate()), signal(SignalKind::hangup())) {
            return tokio::select! {
                _ = tokio::signal::ctrl_c() => 130,
                _ = term.recv() => 143,
                _ = hangup.recv() => 129,
            };
        }
    }
    let _ = tokio::signal::ctrl_c().await;
    130
}

/// How long a Codex review waits for someone to open its page.
const UNOPENED_GRACE: std::time::Duration = std::time::Duration::from_secs(2 * 60 * 60);

struct Args {
    directory: Option<String>,
    remote: Option<bool>,
    open: bool,
    port: Option<u16>,
    dev: bool,
    /// A harness adapter runs this, so a closed review has no model to tell.
    adapter: bool,
    /// A path in the repository to review when the user names none.
    near: Option<String>,
    /// The Codex thread that gets the feedback, instead of stdout.
    codex: Option<String>,
    /// The adapter reads events (see the top of this file). One that doesn't is from before an update.
    events: bool,
    /// Copy the feedback too, for a person who runs yin on their own.
    copy: bool,
    /// What to review instead of everything a pull request would show.
    target: Option<Target>,
    /// An agent's `/yin help`: the options, and no review.
    help: bool,
}

/// One view of the working tree, or commits, or a pull request: each option names one, and
/// two at once are refused.
#[derive(Debug, PartialEq)]
enum Target {
    Uncommitted,
    Staged,
    Base(String),
    Commit(String),
    Last(usize),
    Pr(u64),
}

impl Target {
    /// What it reviews, as the page names it.
    async fn scope(&self, root: &Path) -> Result<Scope, String> {
        let commits = |from: String, to: String| Scope::Commits { from, to };
        Ok(match self {
            Target::Uncommitted => Scope::Uncommitted { base: None },
            Target::Staged => Scope::Staged { base: None },
            Target::Base(base) => Scope::All { base: Some(base.clone()) },
            Target::Pr(number) => Scope::Pr { number: *number },
            Target::Commit(reference) => {
                if jj::of(root).is_none() {
                    let id = git::commit_id(root, reference).await?;
                    return Ok(commits(id.clone(), id));
                }
                // In Jujutsu a change, which the review follows as it is rewritten. Its working copy
                // is one too, but jj is read without snapshotting it (it would write): its files on
                // disk are the uncommitted view's.
                let why = match jj::scope(root, reference).await {
                    Ok(scope) => return Ok(scope),
                    Err(why) => why,
                };
                // Or by its commit alone, where only that can be told: by Git, or by an older jj.
                match git::commit_id(root, reference).await {
                    Ok(id) if jj::working_copy(root).await.is_ok_and(|copy| copy.commit == id) => {
                        Scope::Uncommitted { base: None }
                    }
                    Ok(id) if id.bytes().any(|byte| byte != b'0') => commits(id.clone(), id),
                    _ => return Err(why),
                }
            }
            // From the commit the files sit on, as the page's own picker reads it, along first parents.
            Target::Last(n) => {
                let tip = git::head_and_branch(root, None).await?.commit.ok_or("There are no commits here yet.")?;
                let from = git::first_parent(root, &tip, n - 1).await;
                let from = from.ok_or(format!("There are fewer than {n} commits here."))?;
                if jj::of(root).is_some()
                    && let Ok(scope) = jj::scope(root, &format!("{from}::{tip}")).await
                {
                    return Ok(scope);
                }
                commits(from, tip)
            }
        })
    }
}

fn parse_review(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        directory: None,
        remote: None,
        open: true,
        port: std::env::var("YIN_PORT").ok().and_then(|p| p.parse().ok()),
        dev: false,
        adapter: false,
        near: None,
        codex: None,
        events: false,
        copy: false,
        target: None,
        help: false,
    };
    // What the user typed is read on its own: it can neither reach an adapter's
    // flags nor take them as values.
    match args.iter().position(|arg| arg == "--typed") {
        Some(at) => {
            parsed.adapter = true;
            let typed = args.get(at + 1).ok_or("--typed needs a value.")?;
            parse_words(&mut parsed, &spoken(harness::split(typed)?), false)?;
            parse_words(&mut parsed, &[&args[..at], &args[at + 2..]].concat(), true)?;
        }
        None => parse_words(&mut parsed, args, false)?,
    }
    Ok(parsed)
}

/// The options an agent's `/yin` takes as plain words, as `/yin last 2` for `--last 2`.
const WORDS: [&str; 10] = ["uncommitted", "staged", "base", "commit", "change", "last", "pr", "local", "remote", "help"];

/// What was typed after `/yin`, its plain words read as options. A folder of such a name is
/// `./last`, and an option's value stays as it is (`base last`).
fn spoken(words: Vec<String>) -> Vec<String> {
    let mut value = false;
    let mut out = Vec::with_capacity(words.len());
    for word in words {
        let word = if !value && WORDS.contains(&word.as_str()) { format!("--{word}") } else { word };
        value = !value
            && matches!(word.as_str(), "--base" | "--commit" | "--change" | "--revision" | "-r" | "--last" | "--pr" | "--port");
        out.push(word);
    }
    out
}

fn parse_words(parsed: &mut Args, args: &[String], adapter: bool) -> Result<(), String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        let mut value = |name: &str| inline.clone().or_else(|| iter.next().cloned()).ok_or(format!("{name} needs a value."));
        // What to review: one thing, which may be said twice (by the user and their agent, say).
        let mut pick = |target: Target| match &parsed.target {
            Some(picked) if *picked != target => {
                Err("Pass one of --uncommitted, --staged, --base, --commit, --change, --last and --pr.".to_string())
            }
            _ => {
                parsed.target = Some(target);
                Ok(())
            }
        };
        match flag {
            "--base" => pick(Target::Base(value("--base")?))?,
            "--port" => parsed.port = Some(value("--port")?.parse().map_err(|_| "--port needs a number.")?),
            "--uncommitted" => pick(Target::Uncommitted)?,
            "--staged" => pick(Target::Staged)?,
            "--remote" => parsed.remote = Some(true),
            "--local" => parsed.remote = Some(false),
            "--no-open" => parsed.open = false,
            "--dev" => parsed.dev = true,
            "--copy" => parsed.copy = true,
            // One option under Git's word and Jujutsu's, with jj's own flag for it.
            "--commit" | "--change" | "--revision" | "-r" => pick(Target::Commit(value(flag)?))?,
            "--last" => {
                let n = value("--last")?.parse().ok().filter(|n| (1..=10_000).contains(n));
                pick(Target::Last(n.ok_or("--last needs a number of commits.")?))?;
            }
            "--pr" => {
                let number = value("--pr")?;
                let number = number.trim_start_matches('#').parse().ok().filter(|n| *n > 0);
                pick(Target::Pr(number.ok_or("--pr needs a pull request number.")?))?;
            }
            // Only an agent's command gets here: `yin --help` is answered before a review starts.
            "-h" | "--help" => parsed.help = true,
            "--near" if adapter => parsed.near = Some(value("--near")?),
            "--codex" if adapter => parsed.codex = Some(value("--codex")?),
            "--events" if adapter => parsed.events = true,
            flag if flag.starts_with('-') => return Err(format!("Unknown option {flag}. Add --help to see the options.")),
            _ if parsed.directory.is_none() => parsed.directory = Some(arg.clone()),
            _ => return Err("Pass at most one directory.".into()),
        }
    }
    Ok(())
}

/// Opens a running review's page again when no browser has it any more.
pub fn reopen(url: &str) {
    // A review listens on loopback at the port of any link it printed. Only one
    // that opens a browser itself does again; its answer says whether it wants to.
    let authority = url.strip_prefix("http://").and_then(|rest| rest.split('/').next()).unwrap_or_default();
    let Some(port) = authority.rsplit_once(':').and_then(|(_, port)| port.parse::<u16>().ok()) else { return };
    let host = format!("127.0.0.1:{port}");
    let ask = || -> std::io::Result<String> {
        let wait = std::time::Duration::from_secs(2);
        let mut stream = std::net::TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), wait)?;
        stream.set_read_timeout(Some(wait))?;
        write!(stream, "GET /api/reopen HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        Ok(answer)
    };
    if ask().is_ok_and(|answer| answer.ends_with("{\"reopen\":true}")) {
        let query = url.split_once('?').map(|(_, query)| format!("?{query}")).unwrap_or_default();
        open_browser(&format!("http://{host}/{query}"));
    }
}

fn open_browser(url: &str) {
    let browser = std::env::var("YIN_BROWSER").or_else(|_| std::env::var("BROWSER")).ok();
    if browser.as_deref() == Some("none") {
        return;
    }
    let mut command = match browser {
        Some(browser) => {
            let mut command = std::process::Command::new(browser);
            command.arg(url);
            command
        }
        None if cfg!(target_os = "macos") => {
            let mut command = std::process::Command::new("open");
            command.arg(url);
            command
        }
        None if cfg!(windows) => {
            let mut command = std::process::Command::new("cmd");
            command.args(["/c", "start", "", url]);
            command
        }
        None => {
            let mut command = std::process::Command::new("xdg-open");
            command.arg(url);
            command
        }
    };
    let _ = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// The repository a review is of: the folder it was given, else the one the agent last worked
/// in, else the one it runs in. Relative paths are from `cwd`.
async fn root_of(args: &Args, cwd: &Path) -> Result<PathBuf, String> {
    let near = match (&args.directory, &args.near) {
        (None, Some(path)) => harness::repository_near(path, cwd).await,
        _ => None,
    };
    match near {
        Some(root) => Ok(root),
        None => git::find_root(&cwd.join(args.directory.as_deref().unwrap_or("."))).await,
    }
}

/// What `yin review <args>` run in `cwd` does first, found as it would find it.
pub enum Starts {
    /// It answers with its help, which needs no repository.
    Help(&'static str),
    /// It reviews this repository.
    Review(PathBuf),
}

/// What `yin review <args>` run in `cwd` would do first; why it would not start, otherwise, as it
/// would say.
pub fn starts(args: &[String], cwd: &Path) -> Result<Starts, String> {
    let args = parse_review(args)?;
    if args.help {
        return Ok(Starts::Help(AGENT_HELP));
    }
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|error| error.to_string())?;
    runtime.block_on(root_of(&args, cwd)).map(Starts::Review)
}

async fn review(args: &[String]) -> Result<Ended, String> {
    let args = parse_review(args)?;
    // Shown as what the command says, not as a failure; an adapter that predates it fails below.
    if args.help && args.events {
        let _ = emit(&json!({ "event": "help", "text": AGENT_HELP }).to_string());
        return Ok(Ended::Done);
    }
    if args.help {
        return Err(AGENT_HELP.into());
    }
    let wanted = args.remote.or_else(|| match std::env::var("YIN_REMOTE").ok()?.as_str() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    });
    // Asked while the repository is found. What ends the review before then does not wait for it.
    let machine = (wanted != Some(false)).then(|| tokio::spawn(tailnet::find()));
    let root = root_of(&args, Path::new(".")).await?;
    git::keep_lfs_out_of(&root)?;
    if args.target == Some(Target::Staged) && jj::of(&root).is_some() {
        return Err("Jujutsu has no staging area: review the working copy with --uncommitted.".into());
    }
    install::refresh(&root);
    // An adapter loaded before an update speaks the old way; the refresh above has just replaced it.
    if args.adapter && !args.events {
        return Err(
            "This agent still runs an older Yin adapter. Restart the session; if that doesn't help, run yin install, which says what keeps the new one out."
                .into(),
        );
    }
    if let Some(Target::Base(base)) = &args.target {
        git::find_base(&moment::Moment::new(&root), Some(base)).await?;
    }
    let scope = match &args.target {
        Some(target) => target.scope(&root).await?,
        None => Scope::All { base: None },
    };
    // A Codex review has no harness process to end it.
    let unopened = args.codex.is_some().then_some(UNOPENED_GRACE);
    let dev = args.dev.then(|| PathBuf::from(env!("YIN_WEB_DIST")));

    let over_ssh = std::env::var_os("SSH_CONNECTION").is_some();
    let machine = match machine {
        Some(machine) => machine.await.unwrap_or_default(),
        None => None,
    };
    if wanted == Some(true) && machine.is_none() {
        return Err("--remote needs Tailscale running on this machine. Without it, forward the port with ssh -L.".into());
    }
    let secret = random_token(24);
    let tailnet = |machine: &tailnet::Machine| {
        let mut hosts = vec![machine.ip.to_string()];
        if machine.name != hosts[0] {
            let short = machine.name.split('.').next().unwrap_or(&machine.name).to_string();
            hosts.extend([machine.name.clone(), short]);
        }
        server::Tailnet {
            ip: machine.ip,
            hosts,
            secret: secret.clone(),
            owner: machine.owner.map(|account| server::Owner { account, cli: machine.cli.clone() }),
        }
    };
    let opens = args.open && !over_ssh;
    let options = |tailnet| server::Options {
        root: root.clone(),
        scope: scope.clone(),
        port: args.port.unwrap_or(0),
        tailnet,
        dev: dev.clone(),
        unopened,
        opens,
        compress: over_ssh,
    };

    let (mut session, machine) = match &machine {
        Some(machine) => match server::start(options(Some(tailnet(machine)))).await {
            Ok(session) => (session, Some(machine)),
            // An address Tailscale named but this machine cannot listen on.
            Err(why) if wanted.is_none() => {
                eprintln!("Not on the tailnet: {why}");
                (server::start(options(None)).await?, None)
            }
            Err(why) => return Err(why),
        },
        None => (server::start(options(None)).await?, None),
    };
    // Loopback takes the link as well while the page is on the tailnet.
    let query = if machine.is_some() { format!("?t={secret}") } else { String::new() };
    let local = format!("http://127.0.0.1:{}/{query}", session.port);
    let shown = match machine {
        Some(machine) => format!("http://{}:{}/{query}", machine.name, session.port),
        None => local.clone(),
    };
    eprintln!("Yin is open at {shown}");
    if let Some(machine) = machine {
        let who = if machine.owner.is_some() { "Your devices on Tailscale" } else { "Devices on your tailnet" };
        eprintln!("{who} can open that link, for this review only; on this machine it is also at {local}");
    }
    let events = args.adapter;
    if events {
        let _ = emit(&json!({ "event": "open", "url": shown }).to_string());
    }
    // Typed by a person rather than run by an agent's tool.
    if !args.adapter && std::io::stdout().is_terminal() && std::io::stderr().is_terminal() {
        let finish = if cfg!(target_os = "macos") { "⌘↵" } else { "Ctrl+Enter" };
        let copy = if args.copy { ", and is copied to paste into any agent" } else { "; pass --copy to copy it as well" };
        eprintln!("Comment on lines, then press Finish ({finish}). The feedback prints here{copy}.");
    }
    if opens {
        open_browser(&local);
    }

    let outcome = (&mut session.outcome).await.unwrap_or(Outcome::Closed);
    let root_text = root.to_string_lossy().into_owned();
    let text = match outcome {
        Outcome::Submitted(submission) => Some(feedback::format(&submission, &git::repository_name(&root), &root_text)),
        Outcome::Unopened => None,
        Outcome::Closed => (!args.adapter).then(|| feedback::CLOSED.to_string()),
    };
    // An adapter's harness has no model waiting, so a pass ends quietly instead of starting a turn.
    let passed = args.adapter && text.as_deref() == Some(feedback::PASSED);
    let text = text.filter(|_| !passed);
    let submitted = text.as_ref().is_some_and(|text| text != feedback::CLOSED);
    // Kept before anything can fail: the page closes as soon as it has its answer.
    let output = match &text {
        _ if args.codex.is_some() => None,
        _ if !events => text.clone(),
        Some(text) => Some(harness::receipt(text, &root)),
        None if passed => Some(json!({ "event": "passed" }).to_string()),
        None => Some(json!({ "event": "closed" }).to_string()),
    };
    // Its log (stdout) says it is no longer open: a `$yin` from now on waits for it.
    if args.codex.is_some() {
        let _ = emit(&json!({ "event": "finishing" }).to_string());
    }
    // Let the page receive its answer before the process ends.
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    if let Some(thread) = &args.codex {
        harness::finish_codex(thread, text.as_deref(), &root);
    } else if let Some(output) = output {
        let printed = emit(&output);
        // Nobody is reading any more; an adapter's receipt already kept it.
        if printed.is_err() && submitted && !args.adapter {
            return Err(match harness::keep(&random_token(24), &output, &root) {
                Some(file) => format!("Nothing read the feedback. It is kept in {}", file.display()),
                None => "Nothing read the feedback, and there was nowhere to keep it: it is printed above.".into(),
            });
        }
    }
    let commented = submitted && text.as_deref() != Some(feedback::PASSED);
    if let Some(text) = text.as_deref().filter(|_| args.copy && commented && !args.adapter) {
        match clipboard::copy(text) {
            Ok(place) => eprintln!("Copied the feedback to {place}."),
            Err(why) => eprintln!("yin: Could not copy the feedback: {why}."),
        }
    }
    Ok(Ended::Done)
}

/// Waits for `child` up to `limit`: how it ended, or None, once it is stopped for taking longer.
/// A review past its outcome waits on nothing longer than this, so it ends when it is asked to.
pub fn finished_within(child: &mut std::process::Child, limit: std::time::Duration) -> Option<std::process::ExitStatus> {
    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if started.elapsed() < limit => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Writes a line of the review's result on stdout, whole and at once.
fn emit(line: &str) -> std::io::Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}").and_then(|()| stdout.flush())
}

/// What `--help` and `--version` answer: theirs to print on stdout, where no review is running.
#[allow(clippy::print_stdout)]
fn answer(text: &str) {
    println!("{text}");
}

fn main() -> ExitCode {
    let code = run();
    // Whatever ran Git, Git LFS's folder for this process goes with it.
    git::forget_lfs_storage();
    code
}

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (command, rest) = match args.split_first() {
        Some((command, rest)) => (command.as_str(), rest.to_vec()),
        None => ("review", Vec::new()),
    };
    let asks_help = rest.iter().any(|arg| arg == "-h" || arg == "--help");
    let help_for = |text: &str| {
        answer(text);
        Ok(())
    };
    let result: Result<(), String> = match command {
        "-v" | "--version" => {
            answer(VERSION);
            Ok(())
        }
        "-h" | "--help" | "help" => match rest.first().map(String::as_str) {
            Some("review") => help_for(REVIEW_HELP),
            Some("install") => help_for(install::INSTALL_HELP),
            Some("update") => help_for(update::HELP),
            Some("status") => help_for(STATUS_HELP),
            Some("uninstall") => help_for(UNINSTALL_HELP),
            _ => help_for(&help()),
        },
        "install" if asks_help => help_for(install::INSTALL_HELP),
        "update" if asks_help => help_for(update::HELP),
        "status" if asks_help => help_for(STATUS_HELP),
        "uninstall" if asks_help => help_for(UNINSTALL_HELP),
        "install" => install::parse_install(&rest).and_then(|request| install::install(&request)),
        "update" => update::update(&rest),
        "status" if rest.is_empty() => {
            let shown = install::status();
            // `yin status` reviewed a folder of that name before the command existed.
            if std::path::Path::new("status").is_dir() {
                eprintln!("To review the folder called status instead, run: yin review status");
            }
            shown
        }
        "uninstall" if rest.is_empty() => install::uninstall(),
        "status" | "uninstall" => Err(format!(
            "{command} takes no arguments. See: yin {command} --help, or review a folder called {command} with: yin review {command}"
        )),
        "hook" if rest.first().is_some_and(|name| name == "codex") => {
            harness::codex_hook();
            Ok(())
        }
        "hook" if rest.first().is_some_and(|name| name == "delivered") => {
            if let Some(receipt) = rest.get(1) {
                harness::delivered(receipt);
            }
            Ok(())
        }
        "hook" if rest.first().is_some_and(|name| name == "reopen") => {
            if let Some(url) = rest.get(1) {
                reopen(url);
            }
            Ok(())
        }
        // A word that is no folder here, but close to a command.
        word if word != "review" && !word.starts_with('-') && !std::path::Path::new(word).exists() && meant(word).is_some() => {
            Err(format!("Unknown command {word}. Did you mean: yin {}?", meant(word).unwrap_or_default()))
        }
        // `yin . --help`; an adapter passes what was typed as one value of --typed.
        _ if args.iter().any(|arg| arg == "-h" || arg == "--help") && !args.iter().any(|arg| arg == "--typed") => {
            help_for(REVIEW_HELP)
        }
        _ => {
            // `yin ../repo` and `yin --base main` read as a review.
            let review_args = if command == "review" { rest } else { args.clone() };
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build();
            match runtime {
                Ok(runtime) => {
                    let result = runtime.block_on(async {
                        tokio::select! {
                            result = review(&review_args) => result,
                            // Returned rather than exited, so what is running is dropped: its
                            // throwaway indexes go, and the Git processes it waits on are stopped.
                            code = stopped() => Ok(Ended::Interrupted(code)),
                        }
                    });
                    // Work still running, such as reading a long history for a search, ends with
                    // the process rather than keeping it up once the review is over.
                    runtime.shutdown_background();
                    match result {
                        Ok(Ended::Interrupted(code)) => return ExitCode::from(code),
                        result => result.map(|_| ()),
                    }
                }
                Err(error) => Err(error.to_string()),
            }
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("yin: {message}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_that_takes_too_long_is_stopped() {
        let run = |words: &[&str], limit: u64| {
            let mut child = std::process::Command::new(words[0]).args(&words[1..]).spawn().unwrap();
            let started = std::time::Instant::now();
            (
                finished_within(&mut child, std::time::Duration::from_millis(limit)).map(|status| status.success()),
                started.elapsed(),
            )
        };
        assert_eq!(run(&["true"], 5_000).0, Some(true));
        let (ended, took) = run(&["sleep", "30"], 200);
        assert_eq!(ended, None);
        assert!(took < std::time::Duration::from_secs(5));
    }

    #[test]
    fn one_thing_to_review_at_most() {
        let parse = |line: &str| parse_review(&line.split(' ').map(String::from).collect::<Vec<_>>());
        assert_eq!(parse("--staged").unwrap().target, Some(Target::Staged));
        assert_eq!(parse("--base main").unwrap().target, Some(Target::Base("main".into())));
        assert_eq!(parse("--last=2").unwrap().target, Some(Target::Last(2)));
        for line in ["--staged --base main", "--uncommitted --staged", "--base main --pr 1", "--pr 1 --uncommitted"] {
            assert!(parse(line).is_err(), "{line}");
        }
        // As an agent's words, too.
        let typed = |words: &str| parse_review(&["--typed".into(), words.into(), "--events".into()]);
        assert!(typed("staged base main").is_err());
        assert_eq!(typed("uncommitted").unwrap().target, Some(Target::Uncommitted));
        // The same thing said twice is still one thing; said differently, it is two.
        assert_eq!(parse("--staged --staged").unwrap().target, Some(Target::Staged));
        assert_eq!(typed("base main base main").unwrap().target, Some(Target::Base("main".into())));
        assert!(parse("--last 2 --last 3").is_err());
        assert!(parse("--base main --base dev").is_err());
    }

    #[test]
    fn an_agents_plain_words_are_options_but_not_their_values() {
        let words = |text: &str| spoken(harness::split(text).unwrap());
        assert_eq!(words("last 2"), ["--last", "2"]);
        assert_eq!(words("../repo pr #42"), ["../repo", "--pr", "#42"]);
        assert_eq!(words("base last uncommitted"), ["--base", "last", "--uncommitted"]);
        assert_eq!(words("--commit pr"), ["--commit", "pr"]);
        assert_eq!(words("./last help"), ["./last", "--help"]);
    }
}
