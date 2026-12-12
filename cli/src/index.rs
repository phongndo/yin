//! Git's index, its list of every tracked file. In a large repository most of a diff's time goes to
//! asking the disk whether each of them changed, though the look the review began with has just said
//! which did. So Yin's own copy of the index says of the others that they did not ("assume
//! unchanged"), and Git goes straight to those that changed.
//!
//! Only an index laid out wholly as read here is marked. Any other is copied as it is, and is only
//! slower: one of another version, or split, or sparse.

use std::collections::HashSet;
use std::io::{BufRead, ErrorKind, Read, Result, Write};

/// Before each entry's path: when the file was written and changed, where it is, its mode, whose it
/// is and its size; then its object's id, and its flags.
const BEFORE_ID: usize = 40;
const MODE: usize = 24;
const ASSUME_UNCHANGED: u8 = 0x80;
/// More flags follow (left out of the working tree, or only meant to be added).
const EXTENDED: u8 = 0x40;
/// A side of a conflict.
const STAGE: u8 = 0x30;

/// Copies an index of `length` bytes with every entry marked as unchanged but those at the paths
/// `changed`; ids are `id` bytes long. What it can't vouch for is not marked: a conflict, a repository within this one,
/// and an entry with flags of its own. An index that is not as expected is an error, found with part
/// of it written. Nothing is held but an entry at a time: an index can be many megabytes.
pub fn copy_marked(from: &mut impl BufRead, to: &mut impl Write, length: u64, changed: &HashSet<&[u8]>, id: usize) -> Result<()> {
    let number = |bytes: &[u8]| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let mut header = [0; 12];
    // But for the checksum.
    let mut left = take(length, 12 + id as u64)?;
    from.read_exact(&mut header)?;
    expect(header.starts_with(b"DIRC") && matches!(number(&header[4..]), 2 | 3))?;
    to.write_all(&header)?;
    let (mut entry, mut path, mut before) = (Vec::new(), Vec::new(), (Vec::new(), 0));
    for _ in 0..number(&header[8..]) {
        let flags = BEFORE_ID + id;
        entry.resize(flags + 2, 0);
        from.read_exact(&mut entry)?;
        let first = entry[flags];
        if first & EXTENDED != 0 {
            entry.resize(flags + 4, 0);
            from.read_exact(&mut entry[flags + 2..])?;
        }
        path.clear();
        from.read_until(0, &mut path)?;
        expect(path.pop() == Some(0) && !path.is_empty())?;
        // They are in order: where one is not, this is no path.
        let stage = first & STAGE;
        expect((before.0.as_slice(), before.1) < (path.as_slice(), stage))?;
        // A file or a link: a repository has a mode of its own, as a folder of a sparse index has.
        let file = matches!(number(&entry[MODE..]) >> 12, 0o10 | 0o12);
        if file && first & (STAGE | EXTENDED) == 0 && !changed.contains(path.as_slice()) {
            entry[flags] |= ASSUME_UNCHANGED;
        }
        // Each takes a multiple of eight bytes, one of them at least after its path.
        let padding = 8 - (entry.len() + path.len()) % 8;
        let mut zeros = [0; 8];
        from.read_exact(&mut zeros[1..padding])?;
        expect(zeros == [0; 8])?;
        left = take(left, (entry.len() + path.len() + padding) as u64)?;
        to.write_all(&entry)?;
        to.write_all(&path)?;
        to.write_all(&zeros[..padding])?;
        std::mem::swap(&mut before.0, &mut path);
        before.1 = stage;
    }
    // Then come parts of other kinds, by name and length.
    while left > 0 {
        let mut part = [0; 8];
        from.read_exact(&mut part)?;
        // Git can do without one named in capitals. What another says changes what the entries do.
        expect(part[0].is_ascii_uppercase())?;
        let length = u64::from(number(&part[4..]));
        left = take(left, 8 + length)?;
        to.write_all(&part)?;
        expect(std::io::copy(&mut (&mut *from).take(length), to)? == length)?;
    }
    // Last the index's own checksum, which Git reads past unless it is asked to check it.
    expect(std::io::copy(from, to)? == id as u64)
}

/// What is left of `left` bytes after `length` more; an error where there are not as many.
fn take(left: u64, length: u64) -> Result<u64> {
    left.checked_sub(length).ok_or_else(|| ErrorKind::InvalidData.into())
}

fn expect(as_expected: bool) -> Result<()> {
    if as_expected { Ok(()) } else { Err(ErrorKind::InvalidData.into()) }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Stdio;

    use super::copy_marked;
    use crate::git::fixture;

    fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
        let output = fixture::git(dir).args(args).stdout(Stdio::piped()).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        output.stdout
    }

    /// The index of `dir` marked as `git status` finds it, where it can be.
    fn marked(dir: &Path, id: usize) -> Option<Vec<u8>> {
        let status = git(dir, &["status", "--porcelain=v2", "-z", "--no-renames", "--untracked-files=no"]);
        let changed = status.split(|byte| *byte == 0).filter(|entry| !entry.is_empty()).map(|entry| {
            let fields = if entry[0] == b'u' { 10 } else { 8 };
            entry.splitn(fields + 1, |byte| *byte == b' ').nth(fields).unwrap()
        });
        let index = std::fs::read(dir.join(".git/index")).unwrap();
        let mut copy = Vec::new();
        copy_marked(&mut &index[..], &mut copy, index.len() as u64, &changed.collect(), id).ok()?;
        assert_eq!(copy.len(), index.len());
        Some(copy)
    }

    /// What differs, in every way Yin asks, is the same by the marked index as by the repository's
    /// own, with one of each kind of change there is, and files that only look changed.
    #[test]
    fn a_marked_index_changes_nothing_git_says_but_how_soon() {
        for (format, id) in [("sha1", 20), ("sha256", 32)] {
            let root = std::env::temp_dir().join(format!("yin-marked-{}", crate::random_token(8)));
            let dir = &root.join("repo");
            std::fs::create_dir_all(dir).unwrap();
            let write = |name: &str, text: &str| {
                let path = dir.join(name);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            };
            let object_format = format!("--object-format={format}");
            git(dir, &["init", "-q", "-b", "main", &object_format]);
            // Names of every length there is padding for, and some that are in order only as bytes.
            for length in 1..=24 {
                write(&format!("same/{}", "n".repeat(length)), "same\n");
            }
            for name in ["a", "a.b", "a/b", "a0", "é", "z z", "edited", "staged", "both", "gone", "removed", "mode", "touched"] {
                write(if name == "a" { "a-file" } else { name }, &format!("{name}\n"));
            }
            for name in ["link", "fought", "hidden", "to-link"] {
                write(name, "one\n");
            }
            git(dir, &["init", "-q", &object_format, "inner"]);
            git(&dir.join("inner"), &["commit", "-q", "--allow-empty", "-m", "inner"]);
            git(dir, &["-c", "advice.addEmbeddedRepo=false", "add", "-A"]);
            git(dir, &["commit", "-qm", "one"]);
            git(dir, &["checkout", "-qb", "other"]);
            write("fought", "theirs\n");
            git(dir, &["commit", "-qam", "theirs"]);
            git(dir, &["checkout", "-q", "main"]);
            write("fought", "ours\n");
            write("a/b", "committed since\n");
            git(dir, &["commit", "-qam", "two"]);
            let fight = fixture::git(dir).args(["merge", "-q", "other"]).output().unwrap();
            assert!(!fight.status.success());
            write("edited", "edited now\n");
            write("staged", "staged now\n");
            write("both", "staged\n");
            git(dir, &["add", "staged", "both"]);
            write("both", "and edited\n");
            std::fs::remove_file(dir.join("gone")).unwrap();
            git(dir, &["rm", "-q", "--cached", "removed"]);
            write("meant", "only meant to be added\n");
            git(dir, &["add", "-N", "meant"]);
            git(dir, &["update-index", "--skip-worktree", "hidden"]);
            write("hidden", "what is here is not looked at\n");
            git(&dir.join("inner"), &["commit", "-q", "--allow-empty", "-m", "moved"]);
            let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
            std::fs::File::options().write(true).open(dir.join("touched")).unwrap().set_modified(later).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::{PermissionsExt, symlink};
                std::fs::set_permissions(dir.join("mode"), std::fs::Permissions::from_mode(0o755)).unwrap();
                std::fs::remove_file(dir.join("to-link")).unwrap();
                symlink("edited", dir.join("to-link")).unwrap();
            }

            let plain = root.join("plain");
            let copy = root.join("marked");
            std::fs::copy(dir.join(".git/index"), &plain).unwrap();
            std::fs::write(&copy, marked(dir, id).unwrap()).unwrap();
            let by = |index: &Path, args: &[&str]| {
                let output = fixture::git(dir).env("GIT_INDEX_FILE", index).args(args).stdout(Stdio::piped()).output().unwrap();
                assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
                String::from_utf8_lossy(&output.stdout).into_owned()
            };
            for against in [&["main~1"][..], &["HEAD"], &["other"], &[], &["--cached"]] {
                let args = [&["diff", "--raw", "-p", "--full-index", "--find-renames"], against, &["--"]].concat();
                let said = by(&plain, &args);
                assert_eq!(by(&copy, &args), said, "{args:?}");
                assert!(said.contains("both"), "{args:?}: {said}");
            }
            // Marked are the ones that are as they were, and no other.
            let listed = by(&copy, &["-c", "core.quotePath=false", "ls-files", "-v"]);
            let is = |name: &str| listed.lines().find_map(|line| line[2..].eq(name).then(|| &line[..1])).unwrap();
            for name in ["a-file", "a.b", "a/b", "é", "z z", "link", "touched", "same/n", "same/nnnnnnnnnnnnnnnnnnnnnnnn"] {
                assert_eq!(is(name), "h", "{name}");
            }
            for name in ["edited", "staged", "both", "gone", "mode", "meant", "inner", "to-link"] {
                assert!(is(name) == "H" || (name == "to-link" && cfg!(not(unix))), "{name}: {}", is(name));
            }
            assert_eq!((is("hidden"), is("fought")), ("S", "M"));

            // One cut short or garbled is refused, or is still laid out as an index is, and comes out
            // as long as it was.
            let index = std::fs::read(&plain).unwrap();
            let copies = |index: &[u8]| {
                let mut copy = Vec::new();
                let read = copy_marked(&mut &index[..], &mut copy, index.len() as u64, &[].into(), id);
                assert!(read.is_err() || copy.len() == index.len());
                read.is_ok()
            };
            assert!(copies(&index));
            assert!((0..index.len()).filter(|length| copies(&index[..*length])).count() <= 1);
            for at in 0..index.len() {
                let mut garbled = index.clone();
                garbled[at] ^= 0xff;
                copies(&garbled);
            }

            // Those laid out another way are left alone.
            git(dir, &["update-index", "--index-version", "4"]);
            assert!(marked(dir, id).is_none());
            git(dir, &["update-index", "--index-version", "2"]);
            assert!(marked(dir, id).is_some());
            git(dir, &["update-index", "--split-index"]);
            assert!(marked(dir, id).is_none());
            std::fs::remove_dir_all(&root).unwrap();
        }
    }
}
