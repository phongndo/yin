//! A large diff, written by several Gits at once. Git writes a patch on one core, file after file,
//! so one of thousands of files is listed first (`--raw`, which reads no file that is the same) and
//! each Git is then asked for the files of one stretch of that list.
//!
//! Naming every file would have Git hold each one it tracks against each name, so a part names the
//! highest folders where nothing but its own files changed. Whatever the names, a part stands only
//! if its own record of what it read is its stretch of the list, byte for byte: renames paired and
//! scored alike, and nothing more or less. The parts in order are then what one Git would have
//! written, and one Git is asked instead whenever they are not.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

/// Fewer files than this are not worth another Git.
const FEWEST: usize = 100;

#[derive(Debug, PartialEq)]
pub struct Part {
    /// Its stretch of the list, in bytes.
    stretch: Range<usize>,
    /// What names its files and no other part's, as Git takes a path to the letter.
    pub names: Vec<String>,
}

impl Part {
    /// Where the patch starts in `output`, Git's record of this part and then its patch, if that
    /// record is the stretch of `list` the part is for.
    pub fn patch_in(&self, list: &[u8], output: &[u8]) -> Option<usize> {
        if list.is_empty() && output.is_empty() {
            return Some(0);
        }
        let patch = output.strip_prefix(&list[self.stretch.clone()])?.strip_prefix(b"\0")?;
        Some(output.len() - patch.len())
    }
}

/// A patch in the pieces it was written in, each of whole files: joining them would hold a large
/// one twice. To whoever reads it as JSON, it is one text.
#[derive(Clone, Debug)]
pub struct Patch(Vec<String>);

impl Patch {
    pub fn from_pieces(pieces: Vec<String>) -> Patch {
        Patch(pieces)
    }

    pub fn pieces(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.pieces().flat_map(str::lines)
    }

    pub fn len(&self) -> usize {
        self.0.iter().map(String::len).sum()
    }
}

impl From<String> for Patch {
    fn from(patch: String) -> Patch {
        Patch(vec![patch])
    }
}

impl std::fmt::Display for Patch {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.pieces().try_for_each(|piece| to.write_str(piece))
    }
}

impl serde::Serialize for Patch {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

/// Splits what `records` list, each with where it ends in the list and the paths it names, in at
/// most `most` parts. None where a path can't be passed as text.
pub fn split<'a>(records: &[(usize, Vec<&'a [u8]>)], most: usize) -> Option<Vec<Part>> {
    let count = records.len().div_ceil(FEWEST).clamp(1, most.max(1));
    let size = records.len().div_ceil(count).max(1);
    let mut files: Vec<(&'a str, usize)> = Vec::new();
    for (at, (_, paths)) in records.iter().enumerate() {
        for path in paths {
            files.push((std::str::from_utf8(path).ok()?, at / size));
        }
    }
    // The part each folder belongs to, while every file under it is of one.
    let mut owners: HashMap<&str, Option<usize>> = HashMap::new();
    for (path, part) in &files {
        for above in and_above(path) {
            owners.entry(above).and_modify(|owner| *owner = owner.filter(|owner| owner == part)).or_insert(Some(*part));
        }
    }
    let mut names = vec![BTreeSet::new(); records.len().div_ceil(size)];
    for (path, part) in &files {
        names[*part].insert(and_above(path).find(|above| owners[above].is_some()).unwrap_or(path));
    }
    let mut start = 0;
    let parts = names.into_iter().zip(records.chunks(size)).map(|(names, records)| {
        let end = records.last().map_or(start, |(end, _)| *end);
        let stretch = std::mem::replace(&mut start, end)..end;
        Part { stretch, names: names.into_iter().map(|name| format!(":(top,literal){name}")).collect() }
    });
    Some(parts.collect())
}

/// The folders `path` is in, the highest first, and then itself.
fn and_above(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(|(at, _)| &path[..at]).chain([path])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn records(paths: &[&'static str]) -> Vec<(usize, Vec<&'static [u8]>)> {
        paths.iter().enumerate().map(|(at, path)| (at + 1, path.split('>').map(str::as_bytes).collect())).collect()
    }

    /// Whether Git, given `name`, reads `path`.
    fn names(name: &str, path: &str) -> bool {
        let name = name.strip_prefix(":(top,literal)").unwrap();
        path.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    }

    #[test]
    fn each_part_names_its_own_files_and_no_other_parts() {
        let mut files: Vec<String> = Vec::new();
        for at in 0..997usize {
            files.push(match at % 5 {
                0 => format!("a/{}/{at}.rs", at % 7),
                1 => format!("a/{}/deep/{}/{at}.rs", at % 7, at % 3),
                2 => format!("top {at}"),
                3 => format!("é/*{at}[x]"),
                _ => format!("b/{at}"),
            });
        }
        files.sort();
        // One in a hundred is a rename from far away: its old path is of the part its new one is in.
        let listed: Vec<(usize, Vec<String>)> = files
            .iter()
            .enumerate()
            .map(|(at, file)| {
                (at + 1, if at % 100 == 7 { vec![format!("was/{}", 997 - at), file.clone()] } else { vec![file.clone()] })
            })
            .collect();
        let records: Vec<(usize, Vec<&[u8]>)> =
            listed.iter().map(|(end, paths)| (*end, paths.iter().map(|path| path.as_bytes()).collect())).collect();
        for most in 1..=9 {
            let parts = split(&records, most).unwrap();
            assert_eq!(parts.len(), most);
            assert_eq!(parts.last().unwrap().stretch.end, 997);
            for (end, paths) in &listed {
                for path in paths {
                    let found: Vec<bool> = parts.iter().map(|part| part.names.iter().any(|name| names(name, path))).collect();
                    let own: Vec<bool> = parts.iter().map(|part| part.stretch.contains(&(end - 1))).collect();
                    assert_eq!(found, own, "{path} in {most}");
                }
            }
        }
        // Whole folders, not each file in them.
        assert!(split(&records, 1).unwrap()[0].names.len() < 250);
    }

    #[test]
    fn few_files_are_one_part_and_a_name_that_is_no_text_is_not_split() {
        assert_eq!(split(&records(&["a/b", "a/c", "d>e"]), 6).unwrap().len(), 1);
        assert_eq!(split(&[], 6).unwrap(), []);
        assert_eq!(split(&[(1, vec![b"\xff".as_slice()])], 6), None);
    }

    #[test]
    fn a_part_stands_only_with_the_record_it_was_for() {
        let part = Part { stretch: 2..4, names: Vec::new() };
        assert_eq!(part.patch_in(b"aabbcc", b"bb\0patch"), Some(3));
        assert_eq!(part.patch_in(b"aabbcc", b"bbcc\0patch"), None);
        assert_eq!(part.patch_in(b"aabbcc", b"b\0patch"), None);
        assert_eq!(part.patch_in(b"aabbcc", b""), None);
    }

    #[test]
    fn a_patch_in_pieces_is_one_text() {
        let pieces = ["diff --git a/é b/é\n+\"\t\u{1}\\\n", "", "diff --git a/b b/b\n-\u{FFFD}\n"];
        let patch = Patch::from_pieces(pieces.map(String::from).to_vec());
        assert_eq!(serde_json::to_string(&patch).unwrap(), serde_json::to_string(&pieces.concat()).unwrap());
        assert_eq!(patch.lines().collect::<Vec<_>>(), pieces.concat().lines().collect::<Vec<_>>());
        assert_eq!(patch.len(), pieces.concat().len());
    }
}
