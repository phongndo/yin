//! What Yin wrote, and so what is Yin's. The record keeps each file's hash as written: a file is
//! Yin's while it is exactly that or exactly what this version writes, and the user's otherwise.
//! Nothing is guessed from what a file says.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::files::replace_file;
use super::harnesses::Target;
use super::{failed_at, tilde};
use crate::server::state_dir;

/// What Yin wrote where, by the file's hash.
pub type Written = BTreeMap<PathBuf, String>;

/// What `install` did, for the commands that come after it.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Record {
    pub files: Written,
    /// Where the binary was copied from, when it isn't a link.
    pub copied_from: Option<PathBuf>,
    /// Harnesses the user chose to leave out, by slug, so a later install or
    /// update does not set them up again.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub declined: BTreeSet<String>,
}

pub fn record_file() -> PathBuf {
    state_dir().join("installed.json")
}

/// What Yin wrote, or an empty record when none was kept. One that can't be read is an error, not
/// an empty record: saving over it would lose what tells Yin's files from the user's.
pub fn load_record() -> Result<Record, String> {
    let file = record_file();
    // Read on the way to every review: no pipe put there holds it up.
    match crate::vault::read_path(&file, 64 << 20) {
        Ok(text) => serde_json::from_slice(&text)
            .map_err(|error| format!("{} is damaged ({error}). Fix or delete it, then run this again.", tilde(&file))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Record::default()),
        Err(error) => Err(failed_at(&file)(error)),
    }
}

pub fn record_text(record: &Record) -> String {
    serde_json::to_string_pretty(record).unwrap_or_default() + "\n"
}

pub fn save_record(record: &Record) -> Result<(), String> {
    let file = record_file();
    replace_file(&file, &record_text(record)).map_err(|error| format!("Could not write {}: {error}", tilde(&file)))
}

/// Where the installed binary was copied from, if it was.
pub fn copied_from() -> Option<PathBuf> {
    load_record().ok()?.copied_from
}

pub fn hash(text: impl AsRef<[u8]>) -> String {
    Sha256::digest(text).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whose the file at a path is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ownership {
    /// Nothing is there.
    Absent,
    /// Yin's: exactly what this version writes (`current`), what the record says Yin wrote
    /// (`recorded`), or both.
    Ours { current: bool, recorded: bool },
    /// The user's: something else, a link to nowhere, or what can't be read.
    Theirs,
}

impl Ownership {
    pub fn is_ours(self) -> bool {
        matches!(self, Ownership::Ours { .. })
    }

    /// Yin's by its record, and so unedited since Yin wrote it.
    pub fn is_recorded(self) -> bool {
        matches!(self, Ownership::Ours { recorded: true, .. })
    }

    pub fn is_current(self) -> bool {
        matches!(self, Ownership::Ours { current: true, .. })
    }
}

/// Whose a file is, from what reading it gave and what this version would write there, if anything.
pub fn classify(read: &std::io::Result<Vec<u8>>, file: &Path, content: Option<&str>, written: &Written) -> Ownership {
    match read {
        Ok(now) => {
            let current = content.is_some_and(|content| now == content.as_bytes());
            let recorded = written.get(file).is_some_and(|recorded| hash(now) == *recorded);
            if current || recorded { Ownership::Ours { current, recorded } } else { Ownership::Theirs }
        }
        Err(_) if file.is_symlink() => Ownership::Theirs,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ownership::Absent,
        Err(_) => Ownership::Theirs,
    }
}

/// Whose the file at a path is now.
pub fn ownership(file: &Path, content: Option<&str>, written: &Written) -> Ownership {
    classify(&std::fs::read(file), file, content, written)
}

/// Records as Yin's each file that is exactly what this version writes but has no such hash in the
/// record: an install or refresh that stopped between writing it and saving the record left it so.
/// Unrecorded, it would be taken for the user's once a newer version writes something else there.
/// Whether anything changed.
pub fn adopt_current(targets: &[Target], written: &mut Written) -> bool {
    let mut changed = false;
    for (file, content) in targets.iter().flat_map(|target| &target.files) {
        // Not recorded as it is: a write that stopped before its record took the hash.
        if written.get(file) != Some(&hash(content)) && holds_exactly(file, content) {
            written.insert(file.clone(), hash(content));
            changed = true;
        }
    }
    changed
}

/// Whether `file` is a file (through any link to it, not a pipe or a folder) holding exactly
/// `content`, read no further than that: whatever is there, a review starts at once.
pub fn holds_exactly(file: &Path, content: &str) -> bool {
    crate::vault::read_path(file, content.len() as u64).is_ok_and(|read| read == content.as_bytes())
}

/// Writes a target's files, leaving those already right alone, and records them.
pub fn write_files(target: &Target, written: &mut Written) -> Result<(), String> {
    for (file, content) in &target.files {
        if std::fs::read(file).ok().as_deref() != Some(content.as_bytes()) {
            replace_file(file, content).map_err(failed_at(file))?;
        }
        written.insert(file.clone(), hash(content));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_yins_only_by_its_record_or_as_this_version_writes_it() {
        let dir = std::env::temp_dir().join(format!("yin-classify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("SKILL.md");
        let mut written = Written::new();
        assert_eq!(ownership(&file, Some("new"), &written), Ownership::Absent);
        // It even names yin, but Yin has no record of writing it.
        std::fs::write(&file, "about yin").unwrap();
        assert_eq!(ownership(&file, Some("new"), &written), Ownership::Theirs);
        written.insert(file.clone(), hash("about yin"));
        assert_eq!(ownership(&file, Some("new"), &written), Ownership::Ours { current: false, recorded: true });
        std::fs::write(&file, "new").unwrap();
        assert_eq!(ownership(&file, Some("new"), &written), Ownership::Ours { current: true, recorded: false });
        assert_eq!(ownership(&file, None, &written), Ownership::Theirs);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_older_record_still_reads() {
        let old = r#"{"files":{"/a":"x"},"copied_from":null}"#;
        let record: Record = serde_json::from_str(old).unwrap();
        assert_eq!(record.files.len(), 1);
        assert!(record.declined.is_empty());
    }
}
