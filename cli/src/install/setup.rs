//! `yin install` and `yin uninstall`: the binary first, then each harness's files, and the record
//! of what was written, which is all that tells Yin's files from the user's.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::binary::{Placement, holds_yin, place_binary, placement};
use super::cli::{Request, Selection, choose, report};
use super::codex::{codex_hooks_file, hooked, update_codex};
use super::files::remove_ours;
use super::harnesses::{Target, retired, targets};
use super::record::{Ownership, Record, Written, adopt_current, load_record, ownership, record_file, save_record, write_files};
use super::{bin_path, failed_at, home_dir, lock_file, require_home, tilde};
use crate::channel::{self, Channel};
use crate::server::state_dir;

/// How setting a harness up went, and what to say about it.
#[derive(Clone)]
pub enum Setup {
    Done(String),
    /// The user's own file is there.
    Skipped(String),
    Failed(String),
}

/// The user's own file where one of Yin's would go.
fn taken<'a>(target: &'a Target, written: &Written) -> Option<&'a Path> {
    let file = target.files.iter().find(|(file, content)| ownership(file, Some(content), written) == Ownership::Theirs);
    // Something of theirs in the folder Yin would fill counts too.
    let beside = target.replaces.iter().find(|old| {
        old.parent().is_some_and(|dir| target.files.iter().any(|(file, _)| file.starts_with(dir)))
            && old.exists()
            && !ownership(old, None, written).is_recorded()
    });
    file.map(|(file, _)| file.as_path()).or(beside.map(PathBuf::as_path))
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
        if ownership(file, None, written).is_recorded() {
            if !dry_run {
                remove_ours(file, written)?;
            }
        } else if theirs.is_none() {
            theirs = Some(file);
        }
    }
    let command = target.harness.command;
    Ok(match theirs {
        Some(old) => format!("{command}   ({} isn't Yin's and may run instead)", tilde(old)),
        None => command.into(),
    })
}

/// A harness the user left out: what Yin wrote for it goes, and theirs stays.
/// None when there is nothing of Yin's to remove.
fn leave_out(target: &Target, dry_run: bool, written: &mut Written) -> Option<Setup> {
    let ours = target.files.iter().any(|(file, content)| ownership(file, Some(content), written).is_ours());
    let old: Vec<_> = target.replaces.iter().filter(|old| ownership(old, None, written).is_recorded()).collect();
    let hook = match target.harness.hook.then(hooked) {
        Some(Err(error)) => return Some(Setup::Failed(error)),
        hook => hook == Some(Ok(true)),
    };
    if !ours && old.is_empty() && !hook {
        return None;
    }
    if dry_run {
        return Some(Setup::Skipped("left out; would remove Yin's files".into()));
    }
    let removed = remove_target(target, written, &mut |_| {})
        .and_then(|kept| old.into_iter().try_for_each(|file| remove_ours(file, written)).map(|()| kept));
    let unhooked = if target.harness.hook { update_codex(false, false).map(|_| ()) } else { Ok(()) };
    Some(match (removed, unhooked) {
        (Ok(kept), Ok(())) if kept.is_empty() => Setup::Skipped("left out; removed".into()),
        (Ok(kept), Ok(())) => Setup::Skipped(format!("left out; kept your own {}", tilde(&kept[0]))),
        (Err(error), _) | (_, Err(error)) => Setup::Failed(error),
    })
}

/// Removes the files Yin wrote for a harness and returns those it kept: the
/// user's own, or edited since.
fn remove_target(target: &Target, written: &mut Written, removed: &mut dyn FnMut(&Path)) -> Result<Vec<PathBuf>, String> {
    let mut kept = Vec::new();
    for (file, content) in target.files.iter().filter(|(file, _)| file.exists()).rev() {
        if ownership(file, Some(content), written) == Ownership::Theirs {
            kept.push(file.clone());
            continue;
        }
        remove_ours(file, written)?;
        removed(file);
    }
    Ok(kept)
}

/// Before another version takes over, records what this one wrote that an interrupted install left
/// unrecorded (`adopt_current`): that version knows only the hashes in the record.
pub fn adopt_unrecorded() {
    // Only where Yin was installed: an install saves its record before any file.
    if !record_file().is_file() {
        return;
    }
    let Ok(Ok(lock)) = lock_file().map(|file| file.lock().map(|()| file)) else { return };
    let Ok(mut record) = load_record() else { return };
    let chosen: Vec<_> =
        targets(&home_dir()).into_iter().filter(|target| !record.declined.contains(target.harness.slug)).collect();
    if adopt_current(&chosen, &mut record.files)
        && let Err(error) = save_record(&record)
    {
        eprintln!("yin: {error}");
    }
    drop(lock);
}

pub fn install(request: &Request) -> Result<(), String> {
    require_home()?;
    let me = std::env::current_exe().and_then(std::fs::canonicalize).map_err(|error| error.to_string())?;
    let bin = bin_path();
    if !holds_yin(&bin) {
        return Err(format!("{} is another program. Move it, or set YIN_BIN_DIR to install elsewhere.", tilde(&bin)));
    }
    let dry_run = request.dry_run;
    let all = targets(&home_dir());
    // Asked before anything is held or written: the person may take a while, or quit.
    let Some(Selection { selected, declined }) = choose(&all, request, &load_record()?.declined)? else {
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

    let mut record = load_record()?;
    record.declined = declined;
    match &placement {
        Placement::Kept => {}
        Placement::Linked(_) => record.copied_from = None,
        Placement::Copied(from) => record.copied_from = Some(from.clone()),
    }
    // Saved before any file is written: an install that stops partway leaves a record, which is
    // how a later review knows the files it finds are Yin's and not someone else's copy.
    if !dry_run {
        save_record(&record)?;
    }
    let mut rows = Vec::new();
    let mut files = Vec::new();
    let mut unremoved = 0;
    for target in all {
        let harness = target.harness;
        if !selected.contains(harness.slug) {
            let found = target.home.exists();
            // Declined with its folder gone: what Yin wrote may be elsewhere, as an old Codex skill was.
            if !found && !record.declined.contains(harness.slug) {
                continue;
            }
            match leave_out(&target, dry_run, &mut record.files) {
                Some(setup) => {
                    unremoved += usize::from(matches!(setup, Setup::Failed(_)));
                    rows.push((harness.name, setup));
                }
                None if found => rows.push((harness.name, Setup::Skipped("left out".into()))),
                None => {}
            }
            continue;
        }
        let first = target.files.first().is_some_and(|(file, _)| !record.files.contains_key(file));
        // Codex's `$yin` is the hook alone. It goes in first: the old skill it replaces stays until it has.
        let hook = harness.hook.then(|| update_codex(true, dry_run));
        if let Some(Err(error)) = hook {
            rows.push((harness.name, Setup::Failed(error)));
            continue;
        }
        let mut setup = install_target(&target, dry_run, &mut record.files);
        if matches!(setup, Setup::Done(_)) {
            files.extend(target.files.iter().map(|(file, _)| file.clone()));
        }
        if hook == Some(Ok(true)) {
            files.push(codex_hooks_file());
            let note = "trust the hook when Codex asks";
            setup = match setup {
                Setup::Done(text) => Setup::Done(format!("{text}   {note}")),
                Setup::Skipped(text) => Setup::Done(format!("{}   {note}; {text}", harness.command)),
                failed => failed,
            };
        }
        if let (Some(note), true, Setup::Done(text)) = (harness.first_note, first, &setup) {
            setup = Setup::Done(format!("{text}   {note}"));
        }
        rows.push((harness.name, setup));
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

pub fn uninstall() -> Result<(), String> {
    require_home()?;
    let removed = |file: &Path| eprintln!("removed  {}", tilde(file));
    let lock = lock_file().and_then(|file| file.lock().map(|()| file));
    let _lock = lock.map_err(failed_at(&state_dir()))?;
    let recorded = load_record()?;
    let mut written = recorded.files.clone();
    // One failure stops nothing else: what can go goes, and the record keeps the rest.
    let mut failed = Vec::new();
    let home = home_dir();
    let mut obsolete = retired(&home);
    for target in targets(&home) {
        obsolete.extend(target.replaces.iter().cloned());
        match remove_target(&target, &mut written, &mut |file| removed(file)) {
            Ok(kept) => kept.iter().for_each(|file| eprintln!("kept     {}  (yours, or edited)", tilde(file))),
            Err(error) => failed.push(error),
        }
    }
    for file in obsolete.into_iter().filter(|file| file.exists()) {
        if ownership(&file, None, &written).is_recorded() {
            match remove_ours(&file, &mut written) {
                Ok(()) => removed(&file),
                Err(error) => failed.push(error),
            }
        } else if written.contains_key(&file) {
            eprintln!("kept     {}  (yours, or edited)", tilde(&file));
        }
    }
    if codex_hooks_file().exists() {
        match update_codex(false, false) {
            Ok(true) => eprintln!("removed  a hook from {}", tilde(&codex_hooks_file())),
            Ok(false) => {}
            Err(error) => failed.push(error),
        }
    }
    // Keep the original hashes for everything left behind, including retired
    // commands, edited symlinks and adapters installed under another profile.
    written.retain(|file, _| {
        !matches!(std::fs::symlink_metadata(file), Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
    });
    let record = record_file();
    let saved = if !written.is_empty() {
        // What a later install or update needs from it stays: the harnesses left out, and where a
        // binary kept for running uninstall again was copied from.
        save_record(&Record { files: written, ..recorded })
    } else if record.exists() {
        std::fs::remove_file(&record).map_err(failed_at(&record)).map(|()| removed(&record))
    } else {
        Ok(())
    };
    failed.extend(saved.err());
    let bin = bin_path();
    // Read before the link to it goes.
    let channel = bin.canonicalize().map(|real| channel::of(&real));
    if !holds_yin(&bin) {
        eprintln!("kept     {}  (another program)", tilde(&bin));
    } else if !failed.is_empty() {
        // What is left behind (an adapter, Codex's hook) may run it, and `yin uninstall` again
        // finishes the job once the cause is put right.
        eprintln!("kept     {}  (not all of Yin could be removed; run yin uninstall again)", tilde(&bin));
    } else if bin.exists() || bin.is_symlink() {
        match std::fs::remove_file(&bin).map_err(failed_at(&bin)) {
            Ok(()) => {
                removed(&bin);
                match channel {
                    Ok(Channel::Homebrew { formula, .. }) => eprintln!("Remove the rest with: brew uninstall {formula}"),
                    Ok(Channel::Mise { .. }) => eprintln!("Remove the rest with: mise unuse -g github:phongndo/yin"),
                    Ok(Channel::Nix) => eprintln!("Remove the rest from your Nix profile or flake."),
                    _ => {}
                }
            }
            Err(error) => failed.push(error),
        }
    }
    if failed.is_empty() { Ok(()) } else { Err(failed.join("\n")) }
}
