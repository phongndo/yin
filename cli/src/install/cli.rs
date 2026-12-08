//! What the person asks of `yin install` and is told back: the options, which harnesses to set
//! up (asked at a terminal, else the last choice), the report, and `yin status`.

use std::collections::BTreeSet;
use std::path::PathBuf;

use super::binary::{Placement, holds_yin};
use super::harnesses::{HARNESSES, Target, targets, yin};
use super::record::{Ownership, Record, load_record, ownership};
use super::setup::Setup;
use super::{bin_dir_off_path, bin_path, home_dir, tilde};
use crate::channel::{self, Channel};

/// What `yin install` was asked to do.
#[derive(Default)]
pub struct Request {
    harnesses: Harnesses,
    pub dry_run: bool,
    /// Never ask, as when `yin update` runs it.
    yes: bool,
    with: Vec<String>,
    without: Vec<String>,
}

/// The starting set, before --with and --without amend it. --none is an empty named set.
#[derive(Debug, Default, PartialEq)]
enum Harnesses {
    #[default]
    Detected,
    All,
    Only(Vec<String>),
}

/// The harnesses are listed from `HARNESSES` (a test keeps the two the same).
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
    let (mut all, mut only, mut none) = (false, None::<Vec<String>>, false);
    let mut iter = args.iter();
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
        let mut names = || -> Result<Vec<String>, String> {
            let value = inline.clone().or_else(|| iter.next().cloned());
            let value = value.ok_or(format!("{flag} needs a list of harnesses, such as claude,codex."))?;
            Ok(value.split(',').map(|name| name.trim().to_ascii_lowercase()).filter(|name| !name.is_empty()).collect())
        };
        match flag {
            "--all" => switch(&mut all)?,
            "--dry-run" => switch(&mut request.dry_run)?,
            "-y" | "--yes" => switch(&mut request.yes)?,
            "--none" => switch(&mut none)?,
            "--only" => only.get_or_insert_default().extend(names()?),
            "--with" => request.with.extend(names()?),
            "--without" => request.without.extend(names()?),
            other => return Err(format!("Unknown option {other} for install. See: yin install --help")),
        }
    }
    request.harnesses = match (all, only, none) {
        (false, None, false) => Harnesses::Detected,
        (true, None, false) => Harnesses::All,
        (false, Some(names), false) => Harnesses::Only(names),
        (false, None, true) => Harnesses::Only(Vec::new()),
        _ => return Err("Pass one of --all, --only and --none.".into()),
    };
    Ok(request)
}

/// The slug of the harness a name means: its slug, or its name in any case,
/// with dashes or without spaces.
fn slug_of(name: &str) -> Result<&'static str, String> {
    let squash = |text: &str| text.to_ascii_lowercase().replace([' ', '-', '_'], "");
    let found = HARNESSES.iter().find(|harness| harness.slug == name || squash(harness.name) == squash(name));
    found.map(|harness| harness.slug).ok_or_else(|| {
        let slugs: Vec<_> = HARNESSES.iter().map(|harness| harness.slug).collect();
        format!("No harness called {name}. Choose from: {}.", slugs.join(", "))
    })
}

/// Which harnesses to set up, and which the user has now declined, by slug.
pub struct Selection {
    pub selected: BTreeSet<&'static str>,
    pub declined: BTreeSet<String>,
}

/// None when the person quits the question.
pub fn choose(targets: &[Target], request: &Request, declined: &BTreeSet<String>) -> Result<Option<Selection>, String> {
    let named = |names: &[String]| names.iter().map(|name| slug_of(name)).collect::<Result<BTreeSet<_>, _>>();
    // A harness named that has no folder here: only one the table says may be missing.
    let here = |slugs: BTreeSet<&'static str>| {
        let gone = HARNESSES
            .iter()
            .find(|harness| slugs.contains(harness.slug) && !targets.iter().any(|target| target.harness.slug == harness.slug));
        match gone {
            Some(harness) => {
                Err(format!("{} has no folder of its own here: {}", harness.name, harness.missing.unwrap_or("not found.")))
            }
            None => Ok(slugs),
        }
    };
    let with = here(named(&request.with)?)?;
    let without = named(&request.without)?;
    if let Some(both) = with.intersection(&without).next() {
        return Err(format!("{both} is in both --with and --without."));
    }
    let found: BTreeSet<&'static str> =
        targets.iter().filter(|target| target.home.exists()).map(|target| target.harness.slug).collect();
    let mut declined = declined.clone();
    let mut selected: BTreeSet<&'static str> = match &request.harnesses {
        Harnesses::Detected => found.iter().filter(|slug| !declined.contains(**slug)).copied().collect(),
        Harnesses::All => {
            declined.clear();
            targets.iter().map(|target| target.harness.slug).collect()
        }
        Harnesses::Only(only) => {
            let only = here(named(only)?)?;
            declined.extend(found.difference(&only).map(|slug| slug.to_string()));
            only
        }
    };
    selected.extend(&with);
    for slug in &without {
        selected.remove(slug);
        declined.insert(slug.to_string());
    }
    let ask = !request.yes
        && !request.dry_run
        && request.harnesses == Harnesses::Detected
        && with.is_empty()
        && without.is_empty()
        && !found.is_empty()
        && crate::prompt::interactive();
    if ask {
        let shown: Vec<_> = targets.iter().filter(|target| found.contains(target.harness.slug)).collect();
        let mut choices: Vec<_> = shown
            .iter()
            .map(|target| crate::prompt::Choice {
                label: target.harness.name.into(),
                detail: format!("{:5} {}", target.harness.command, tilde(&target.home)),
                on: selected.contains(target.harness.slug),
            })
            .collect();
        let question =
            format!("Set up Yin {} in which agents? With none, run yin in a repository to review it yourself.", crate::VERSION);
        if crate::prompt::pick(&question, &mut choices).is_none() {
            return Ok(None);
        }
        eprintln!();
        for (target, choice) in shown.iter().zip(&choices) {
            let slug = target.harness.slug;
            if choice.on {
                selected.insert(slug);
                declined.remove(slug);
            } else {
                selected.remove(slug);
                declined.insert(slug.into());
            }
        }
    }
    for slug in &selected {
        declined.remove(*slug);
    }
    Ok(Some(Selection { selected, declined }))
}

pub fn report(rows: &[(&str, Setup)], files: &[PathBuf], placement: &Placement, dry_run: bool, none_selected: bool) {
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
    let done = rows.iter().any(|(_, setup)| matches!(setup, Setup::Done(_)));
    let alone = "run yin in a repository to review its changes yourself";
    if rows.is_empty() {
        let known: Vec<_> = targets(&home_dir()).into_iter().map(|target| target.harness.name).collect();
        eprintln!("No agent harness found. Yin works with {}.", known.join(", "));
        eprintln!("Install one, then run: {} install", yin());
        eprintln!("Until then, {alone}.");
    } else if done {
        eprintln!();
        eprintln!("Restart any open session, then type the command to review its changes.");
        eprintln!("Without an agent, {alone}.");
    } else if none_selected && !rows.iter().any(|(_, setup)| matches!(setup, Setup::Failed(_))) {
        eprintln!();
        eprintln!("No agent has Yin. {}; run yin install to add one.", alone[..1].to_uppercase() + &alone[1..]);
    }
    if let Some(dir) = bin_dir_off_path() {
        let path = tilde(&dir);
        if done {
            eprintln!("Your harnesses need nothing more. To run yin yourself, add {path} to your PATH.");
        } else {
            eprintln!("To run yin, add {path} to your PATH.");
        }
    }
}

/// Where each harness stands, for `yin status`.
fn standing(target: &Target, record: &Record) -> (&'static str, String) {
    let harness = target.harness;
    let found = target.home.exists();
    let recorded = target.files.iter().any(|(file, _)| record.files.contains_key(file));
    if record.declined.contains(harness.slug) && (found || recorded) {
        return ("-", format!("left out; add it with: yin install --with {}", harness.slug));
    }
    if !found && !recorded {
        return (" ", "not found".into());
    }
    match harness.hook.then(super::codex::hook_runs) {
        Some(Err(error)) => return ("✗", error),
        Some(Ok(false)) => return ("✗", "not set up; run yin install".into()),
        _ => {}
    }
    let owners: Vec<_> =
        target.files.iter().map(|(file, content)| (file, ownership(file, Some(content), &record.files))).collect();
    if let Some((file, _)) = owners.iter().find(|(file, owner)| file.exists() && *owner == Ownership::Theirs) {
        return ("-", format!("{}   your own {} runs instead", harness.command, tilde(file)));
    }
    if owners.iter().all(|(_, owner)| owner.is_current()) {
        return ("✓", harness.command.into());
    }
    if recorded && target.files.iter().any(|(file, _)| file.exists()) {
        return ("✓", format!("{}   older files; the next review or yin install updates them", harness.command));
    }
    ("✗", "not set up; run yin install".into())
}

/// `yin status` answers on stdout: it is the answer asked for, not news alongside one.
#[allow(clippy::print_stdout)]
pub fn status() -> Result<(), String> {
    let bin = bin_path();
    let record = load_record()?;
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
    let width = targets.iter().map(|target| target.harness.name.len()).max().unwrap_or(0);
    for target in &targets {
        let (mark, text) = standing(target, &record);
        println!("  {mark} {:width$}   {text}", target.harness.name);
    }
    if let Some(dir) = bin_dir_off_path() {
        println!();
        println!("{} is not on your PATH; your harnesses don't need it to be.", tilde(&dir));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_help_lists_every_harness() {
        let slugs: Vec<_> = HARNESSES.iter().map(|harness| harness.slug).collect();
        assert!(INSTALL_HELP.ends_with(&format!("Harnesses: {}", slugs.join(", "))));
    }

    #[test]
    fn options_take_values_inline_or_after() {
        let args = |line: &str| line.split(' ').map(String::from).collect::<Vec<_>>();
        let request = parse_install(&args("--only=claude,Codex --with pi -y")).unwrap();
        assert_eq!(request.harnesses, Harnesses::Only(vec!["claude".into(), "codex".into()]));
        assert_eq!(request.with, ["pi"]);
        assert!(request.yes);
        assert!(parse_install(&args("--yes=1")).is_err());
        assert!(parse_install(&args("--all --none")).is_err());
        assert!(parse_install(&args("--only")).is_err());
        assert!(parse_install(&args("--only= --none")).is_err());
        assert_eq!(parse_install(&args("--none --none")).unwrap().harnesses, Harnesses::Only(Vec::new()));
        assert_eq!(
            parse_install(&args("--only=pi --only=amp")).unwrap().harnesses,
            Harnesses::Only(vec!["pi".into(), "amp".into()])
        );
        assert_eq!(slug_of("oh-my-pi"), Ok("omp"));
        assert!(slug_of("cursor").is_err());
    }
}
