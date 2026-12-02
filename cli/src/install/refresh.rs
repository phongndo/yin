//! After an upgrade, the next review brings the files `install` wrote up to date. Files the user
//! changed or removed stay that way, and the repository under review is never written to, even
//! when it holds the user's harness settings: every file is reached through a `Slot`, which
//! refuses a folder inside it however the path leads there.

use std::path::Path;

use super::codex::hook_runs;
#[cfg(unix)]
use super::files::{real_path, yin_dirs};
use super::harnesses::Target;
use super::record::Written;
#[cfg(unix)]
use super::record::{Ownership, classify, hash, holds_exactly, load_record, record_file, record_text};
#[cfg(unix)]
use super::{bin_path, home_dir, lock_path, tilde};
#[cfg(unix)]
use crate::slot::Slot;

/// Whether the record says every installed target already has what this version writes, and holds
/// no file an earlier version wrote elsewhere: then there is nothing to bring up to date, and
/// nothing on disk need be read. Reading would only find edits, which stay anyway.
fn up_to_date(targets: &[Target], written: &Written) -> bool {
    use super::record::hash;
    targets.iter().all(|target| {
        // Codex's files go with its hook: left as they are while it doesn't run, and while it does,
        // written also where an install from before them has none.
        let hooked = target.harness.hook.then(hook_runs);
        if hooked.as_ref().is_some_and(|runs| *runs != Ok(true)) {
            return true;
        }
        let installed = hooked.is_some() || target.files.iter().any(|(file, _)| written.contains_key(file));
        let old = target.replaces.iter().any(|old| written.contains_key(old));
        !installed
            || (target.files.iter().all(|(file, content)| written.get(file).is_some_and(|recorded| *recorded == hash(content)))
                && !old)
    })
}

#[cfg(unix)]
pub fn refresh(repository: &Path) {
    let me = std::env::current_exe().and_then(std::fs::canonicalize);
    if !me.is_ok_and(|me| bin_path().canonicalize().is_ok_and(|bin| bin == me)) {
        return;
    }
    let Ok(before) = load_record() else { return };
    // A harness left out is not brought up to date, whatever of Yin's is left there.
    let chosen = |declined: &std::collections::BTreeSet<String>| -> Vec<Target> {
        super::harnesses::targets(&home_dir()).into_iter().filter(|target| !declined.contains(target.harness.slug)).collect()
    };
    let targets = chosen(&before.declined);
    // Exactly what this version writes, with no record of it, where Yin was installed (an install
    // saves its record first): one that stopped before recording what it wrote. Recorded below,
    // however up to date the rest. Not where refresh leaves a target alone (Codex without its hook).
    let unrecorded = record_file().is_file()
        && targets
            .iter()
            .filter(|target| !(target.harness.hook && hook_runs() != Ok(true)))
            .flat_map(|target| &target.files)
            .any(|(file, content)| !before.files.contains_key(file) && holds_exactly(file, content));
    if !unrecorded && (before.files.is_empty() || up_to_date(&targets, &before.files)) {
        return;
    }
    let slot = |file: &Path| Slot::open(&real_path(file), repository);
    let (Ok(lock), Ok(kept)) = (slot(&lock_path()), slot(&record_file())) else { return };
    let Ok(lock) = lock.file() else { return };
    // Another review or install is at it.
    if lock.try_lock().is_err() {
        return;
    }
    let Ok(mut record) = load_record() else { return };
    let before = record.clone();
    refresh_targets(&chosen(&record.declined), repository, &mut record.files);
    if record != before
        && let Err(error) = kept.replace(&record_text(&record))
    {
        eprintln!("yin: {}: {error}", tilde(&record_file()));
    }
}

#[cfg(not(unix))]
pub fn refresh(_repository: &Path) {}

#[cfg(unix)]
fn refresh_targets(targets: &[Target], repository: &Path, written: &mut Written) {
    for target in targets {
        // Codex's skill opens `$yin` only through its hook: an old one, which runs Yin itself, is all
        // that opens it until the hook does.
        if target.harness.hook && hook_runs() != Ok(true) {
            continue;
        }
        // What is read and what is written are in the same folder, whatever its path does meanwhile.
        let slots: std::io::Result<Vec<_>> =
            target.files.iter().map(|(file, content)| Ok((file, Slot::open(&real_path(file), repository)?, content))).collect();
        let Ok(slots) = slots else { continue };
        // Each read once, for all that is asked of it.
        let mut owners: Vec<_> =
            slots.iter().map(|(file, slot, content)| (classify(&slot.read(), file, Some(content), written), *file)).collect();
        // Exactly what this version writes, which the record has no hash of: a write that stopped
        // before its record was saved. It is Yin's, and recorded so, or the next version would take it
        // for the user's.
        for ((owner, file), (.., content)) in owners.iter_mut().zip(&slots) {
            if *owner == (Ownership::Ours { current: true, recorded: false }) {
                written.insert((*file).clone(), hash(content));
                *owner = Ownership::Ours { current: true, recorded: true };
            }
        }
        let replaced: Vec<_> = target
            .replaces
            .iter()
            .filter(|file| written.contains_key(*file))
            .filter_map(|file| Some((file, Slot::open(file, repository).ok()?)))
            .filter(|(file, slot)| classify(&slot.read(), file, None, written).is_recorded())
            .collect();
        // All of a target's files or none: they belong to one version. One the user removed, or
        // one Yin never wrote, keeps them all as they are.
        let untouched = owners.iter().all(|(owner, file)| match owner {
            Ownership::Absent => !written.contains_key(*file),
            owner => owner.is_recorded(),
        });
        // Codex is installed while its hook runs, as it does here, though its files came later.
        let installed = slots.iter().any(|(file, ..)| written.contains_key(*file)) || target.harness.hook;
        let stale = owners.iter().any(|(owner, _)| !owner.is_current()) || !replaced.is_empty();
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
        for (file, slot) in replaced {
            if let Err(error) = slot.remove() {
                eprintln!("yin: {}: {error}", tilde(file));
                continue;
            }
            written.remove(file);
            // The folders it leaves, if they were Yin's own and are now empty; checked as the file was.
            for dir in yin_dirs(file) {
                if Slot::open(dir, repository).and_then(|slot| slot.remove_empty_folder()).is_err() || dir.exists() {
                    break;
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::install::harnesses::{HARNESSES, Target};
    use crate::install::record::write_files;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yin-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    fn target(files: &[(&Path, &str)]) -> Target {
        Target {
            harness: &HARNESSES[0],
            home: PathBuf::new(),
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
        assert!(!up_to_date(&newer, &written));
        refresh_targets(&newer, &elsewhere, &mut written);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&added).unwrap(), "new");
        assert!(!old.exists());
        assert!(!written.contains_key(&old));
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "edited");
        // What is up to date needs no reading; the edited file is the user's either way.
        assert!(up_to_date(&newer[..1], &written));
        assert!(!up_to_date(&newer[1..], &written));

        // Removed by the user, or never installed.
        std::fs::remove_file(&file).unwrap();
        refresh_targets(&[target(&[(&file, "newer"), (&added, "newer")])], &elsewhere, &mut written);
        refresh_targets(&[target(&[(&dir.join("c/yin.md"), "new")])], &elsewhere, &mut written);
        assert!(!file.exists() && !dir.join("c").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_write_whose_record_was_never_saved_is_recorded_after_all() {
        let dir = scratch("refresh-unrecorded");
        let elsewhere = dir.join("repo");
        std::fs::create_dir(&elsewhere).unwrap();
        let file = dir.join("a/yin.ts");
        let mut written = Written::new();
        write_files(&target(&[(&file, "old")]), &mut written).unwrap();
        // The new text went in, and the process stopped before the record took its hash.
        std::fs::write(&file, "new").unwrap();
        refresh_targets(&[target(&[(&file, "new")])], &elsewhere, &mut written);
        assert_eq!(written.get(&file), Some(&hash("new")));
        // So the version after it takes the file for Yin's, and brings it up to date.
        refresh_targets(&[target(&[(&file, "newer")])], &elsewhere, &mut written);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "newer");

        // `update` records it too, before the next version installs; an edited file stays the user's.
        let mine = dir.join("b/yin.ts");
        std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
        std::fs::write(&mine, "edited").unwrap();
        std::fs::write(&file, "newest").unwrap();
        let targets = [target(&[(&file, "newest"), (&mine, "newest")])];
        assert!(crate::install::record::adopt_current(&targets, &mut written));
        assert_eq!(written.get(&file), Some(&hash("newest")));
        assert!(!written.contains_key(&mine));
        assert!(!crate::install::record::adopt_current(&targets, &mut written));
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
}
