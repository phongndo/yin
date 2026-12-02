//! Yin's private folders: feedback kept until an agent took it, Codex's files for each thread,
//! the copies of jj's index, what Git writes while it is read. Each kind is in the first of a few
//! places (the state folder, the session's runtime folder, a folder in the temporary one) that is
//! not in the repository under review, by any path or mount, and is the user's alone. What writes there knows that repository: the review, and
//! Codex's hook, which finds it as the review it starts will. What only finds what was kept
//! (Codex's hook on any other prompt, `yin hook delivered`) looks in every place, so it needs not
//! know it, and finds it wherever an earlier write had to go.
//!
//! Folders are reached through handles, never through a path again once checked, and nothing is
//! made or changed in a folder before it is checked. A link to Yin's folder is followed only where
//! nobody but the user could have put it (as a dotfiles manager does), never in a folder others
//! may write in, as the temporary one; wherever it leads is checked as any folder is.

use std::ffi::{OsStr, OsString};
use std::io::{Error, ErrorKind, Result};
use std::path::{Component, Path, PathBuf};

pub use imp::{Vault, appended, read_path};
#[cfg(unix)]
pub use imp::{made_or_opened, read_file};

/// More than any file Yin keeps: one larger is not read whole.
const MOST: u64 = 16 << 20;

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// Feedback until an agent's harness took it.
    Unsent,
    /// Each Codex thread's review log, and feedback `codex queue` refused.
    Codex,
    /// jj's index, copied so reading it never writes the repository's.
    Jj,
    /// What Git writes while it is read (a throwaway index, Git LFS's files): gone with Yin.
    Temporary,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Unsent => "unsent",
            Kind::Codex => "codex",
            Kind::Jj => "jj",
            Kind::Temporary => "temporary",
        }
    }
}

/// A place a vault may be: in `parent`, which is made as any folder would be, the folders `own`,
/// which must be the user's alone.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub parent: PathBuf,
    pub own: OsString,
}

impl Candidate {
    fn path(&self, kind: Kind) -> PathBuf {
        self.parent.join(&self.own).join(kind.name())
    }
}

/// Where vaults of this kind may be, in order: what lasts in the state folder first; what goes with
/// Yin in the temporary folder first, which is the faster, and not kept in backups.
fn candidates_for(kind: Kind) -> Vec<Candidate> {
    let mut all = candidates();
    if matches!(kind, Kind::Temporary) {
        all.reverse();
    }
    all
}

/// Where vaults may be, in order.
fn candidates() -> Vec<Candidate> {
    let state = crate::server::state_dir();
    let mut all = vec![Candidate {
        parent: state.parent().map(Path::to_path_buf).unwrap_or_default(),
        own: state.file_name().map(OsStr::to_os_string).unwrap_or_else(|| "yin".into()),
    }];
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|dir| dir.is_absolute()) {
        all.push(Candidate { parent: runtime, own: "yin".into() });
    }
    #[cfg(unix)]
    let own = format!("yin-{}", rustix::process::geteuid().as_raw());
    #[cfg(not(unix))]
    let own = "yin".to_string();
    all.push(Candidate { parent: std::env::temp_dir(), own: own.into() });
    all
}

/// A name of a file in the vault itself, never one that leads out of it.
fn checked(name: &str) -> Result<&str> {
    let one =
        Path::new(name).components().count() == 1 && matches!(Path::new(name).components().next(), Some(Component::Normal(_)));
    if one && !name.contains(['/', '\\']) { Ok(name) } else { Err(ErrorKind::InvalidInput.into()) }
}

/// Why no candidate would do: each one's reason.
fn none_would(why: Vec<String>) -> Error {
    Error::other(if why.is_empty() { "no folder to keep it in".to_string() } else { why.join("; ") })
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::{AsFd, OwnedFd};

    use rustix::fs::{
        AtFlags, FileType, Mode, OFlags, Stat, fchmod, fstat, mkdirat, open, openat, renameat, stat, statat, unlinkat,
    };

    /// A folder to list, or to change the mode of.
    const FOLDER: OFlags = OFlags::RDONLY.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
    /// A folder only to pass through: one the user may pass through but not list, on Linux
    /// (`O_PATH`) and macOS (`O_SEARCH`, which is `O_EXEC | O_DIRECTORY` there); elsewhere, and
    /// where a system refuses that, it is opened as a folder to list (`passing`).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const PASS: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
    #[cfg(target_vendor = "apple")]
    const PASS: OFlags = OFlags::from_bits_retain(0x4000_0000).union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);
    #[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
    const PASS: OFlags = FOLDER;

    /// `name` in `at`, opened with `flags`, or made with `mode` if it isn't there: two making it at
    /// once both have it. One `O_CREAT` open can't promise that: on macOS the slower is told the
    /// file is missing.
    pub fn made_or_opened<P: rustix::path::Arg + Copy>(
        at: impl AsFd,
        name: P,
        flags: OFlags,
        mode: Mode,
    ) -> rustix::io::Result<OwnedFd> {
        let at = at.as_fd();
        let mut tries = 0;
        loop {
            tries += 1;
            match openat(at, name, flags, Mode::empty()) {
                Err(rustix::io::Errno::NOENT) => {}
                opened => return opened,
            }
            match openat(at, name, flags | OFlags::CREATE | OFlags::EXCL, mode) {
                // Made by another since the look: theirs is opened.
                Err(rustix::io::Errno::EXIST) if tries < 100 => {}
                made => return made,
            }
        }
    }

    /// The file at `path`, to append to, made if need be (`made_or_opened`).
    pub fn appended(path: &Path) -> Result<File> {
        let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(ErrorKind::InvalidInput.into());
        };
        let folder = open(folder, FOLDER, Mode::empty())?;
        let flags = OFlags::WRONLY | OFlags::APPEND | OFlags::CLOEXEC;
        Ok(File::from(made_or_opened(&folder, name, flags, Mode::from_raw_mode(0o600))?))
    }

    /// The folder `path` (in `at`, if given) opened with `flags`; one opened only to pass through
    /// is opened to list instead where that is refused, as it is by a system too old for it.
    fn passing(at: Option<&OwnedFd>, path: &Path, flags: OFlags) -> rustix::io::Result<OwnedFd> {
        let opened = |flags| match at {
            Some(at) => openat(at, path, flags, Mode::empty()),
            None => open(path, flags, Mode::empty()),
        };
        opened(flags).or_else(|error| match flags.contains(PASS) && PASS != FOLDER {
            true => opened((flags - PASS) | FOLDER),
            false => Err(error),
        })
    }

    /// The user Yin runs as, whose folders alone it uses.
    #[cfg(not(test))]
    fn me() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    #[cfg(test)]
    thread_local! {
        /// Who a test has Yin take itself for, to see another user's folders as such.
        pub static AS: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    }

    #[cfg(test)]
    fn me() -> u32 {
        AS.with(std::cell::Cell::get).unwrap_or_else(|| rustix::process::geteuid().as_raw())
    }

    /// What a folder is, whatever path leads to it.
    type Id = (u64, u64);

    #[allow(clippy::unnecessary_cast)] // their types differ between systems
    fn id(stat: &Stat) -> Id {
        (stat.st_dev as u64, stat.st_ino as u64)
    }

    /// One of Yin's private folders, held open.
    #[derive(Debug)]
    pub struct Vault {
        dir: OwnedFd,
        path: PathBuf,
    }

    impl Vault {
        /// The vault of this kind to write in: in the first place not in `root`, the repository
        /// under review, made if need be; why none would do, otherwise.
        pub fn open(kind: Kind, root: &Path) -> Result<Vault> {
            Vault::open_in(&candidates_for(kind), kind, root)
        }

        pub fn open_in(candidates: &[Candidate], kind: Kind, root: &Path) -> Result<Vault> {
            Vault::first_in(candidates, kind, root, Ok)
        }

        /// Writes the file `name` in the first vault of this kind, as `open` finds them, that it
        /// can be written in: one that fails (a full disk, a folder gone) loses nothing, as what
        /// reads it looks in every place. Its path, to tell the user.
        pub fn keep(kind: Kind, root: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
            Vault::keep_in(&candidates_for(kind), kind, root, name, bytes)
        }

        pub fn keep_in(candidates: &[Candidate], kind: Kind, root: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
            Vault::first_in(candidates, kind, root, |vault| vault.write(name, bytes))
        }

        /// What `then` makes of the first vault it succeeds with; each one's reason, otherwise.
        fn first_in<T>(candidates: &[Candidate], kind: Kind, root: &Path, then: impl Fn(Vault) -> Result<T>) -> Result<T> {
            let root = Root::of(root)?;
            let mut why = Vec::new();
            for candidate in candidates {
                let made = reach(candidate, kind.name(), &root).and_then(|dir| then(Vault { dir, path: candidate.path(kind) }));
                match made {
                    Ok(made) => return Ok(made),
                    Err(error) => why.push(format!("{}: {error}", candidate.parent.display())),
                }
            }
            Err(none_would(why))
        }

        /// Every vault of this kind there is, each once: to find what any process kept. Nothing
        /// is made, nor any folder changed.
        pub fn existing(kind: Kind) -> Vec<Vault> {
            Vault::existing_in(&candidates_for(kind), kind)
        }

        pub fn existing_in(candidates: &[Candidate], kind: Kind) -> Vec<Vault> {
            let me = me();
            let mut seen = Vec::new();
            let mut found = Vec::new();
            for candidate in candidates.iter().filter(|candidate| candidate.parent.is_absolute()) {
                let reached = (|| {
                    let parent = passing(None, &candidate.parent, PASS).ok()?;
                    let own = passing(Some(&parent), Path::new(&candidate.own), PASS | links(&parent)).ok()?;
                    let at = openat(&own, kind.name(), FOLDER | links(&own), Mode::empty()).ok()?;
                    let stat = fstat(&at).ok()?;
                    (stat.st_uid == me && !seen.contains(&id(&stat))).then(|| (at, id(&stat)))
                })();
                if let Some((dir, folder)) = reached {
                    seen.push(folder);
                    found.push(Vault { dir, path: candidate.path(kind) });
                }
            }
            found
        }

        /// Where it is, to tell the user, and for what reads it by path (jj's copies).
        pub fn path(&self) -> &Path {
            &self.path
        }

        /// Replaces the file `name` in one step, readable only by the user. Its path, to tell them.
        pub fn write(&self, name: &str, bytes: &[u8]) -> Result<PathBuf> {
            let name = checked(name)?;
            let temporary = format!(".{}.{}.tmp", name, crate::random_token(12));
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let mut file = File::from(openat(&self.dir, &temporary, flags, Mode::from_raw_mode(0o600))?);
            let written = file
                .write_all(bytes)
                .and_then(|()| file.sync_all())
                .and_then(|()| Ok(renameat(&self.dir, &temporary, &self.dir, name)?));
            if written.is_err() {
                let _ = unlinkat(&self.dir, &temporary, AtFlags::empty());
            }
            written.map(|()| self.path.join(name))
        }

        /// The file `name` for appending, made if need be, readable only by the user.
        pub fn append(&self, name: &str) -> Result<File> {
            let flags = OFlags::WRONLY | OFlags::APPEND | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let file = File::from(made_or_opened(&self.dir, checked(name)?, flags, Mode::from_raw_mode(0o600))?);
            if FileType::from_raw_mode(fstat(&file)?.st_mode) != FileType::RegularFile {
                return Err(Error::new(ErrorKind::InvalidInput, "not a file"));
            }
            Ok(file)
        }

        /// The file `name`, if it is one: never waiting on a pipe, never following a link, never
        /// reading more than any file of Yin's holds.
        pub fn read(&self, name: &str) -> Result<Vec<u8>> {
            read_file(&self.dir, checked(name)?)
        }

        /// The file `name` as it is, to read or lock, if it is one; nothing is made.
        pub fn existing_file(&self, name: &str) -> Result<File> {
            let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
            let file = File::from(openat(&self.dir, checked(name)?, flags, Mode::empty())?);
            if FileType::from_raw_mode(fstat(&file)?.st_mode) != FileType::RegularFile {
                return Err(Error::new(ErrorKind::InvalidInput, "not a file"));
            }
            Ok(file)
        }

        /// A new folder in it, named `prefix` and a random part, the user's alone: its path, for
        /// what is handed it by path (Git), and to remove it by.
        pub fn folder(&self, prefix: &str) -> Result<PathBuf> {
            let name = format!("{}{}", checked(prefix)?, crate::random_token(12));
            mkdirat(&self.dir, name.as_str(), Mode::from_raw_mode(0o700))?;
            Ok(self.path.join(name))
        }

        /// Whether `other` is this very folder, by whatever path.
        pub fn is(&self, other: &Vault) -> bool {
            matches!((fstat(&self.dir), fstat(&other.dir)), (Ok(one), Ok(two)) if id(&one) == id(&two))
        }

        pub fn remove(&self, name: &str) -> Result<()> {
            match unlinkat(&self.dir, checked(name)?, AtFlags::empty()) {
                Ok(()) | Err(rustix::io::Errno::NOENT) => Ok(()),
                Err(error) => Err(error.into()),
            }
        }

        /// The names in it, in no order: of its files, and of what a file system won't say the
        /// kind of, which reading tells.
        pub fn names(&self) -> Result<Vec<String>> {
            let mut names = Vec::new();
            for entry in rustix::fs::Dir::read_from(&self.dir)? {
                let entry = entry?;
                if let Ok(name) = entry.file_name().to_str()
                    && listed(entry.file_type(), name)
                {
                    names.push(name.to_string());
                }
            }
            Ok(names)
        }
    }

    /// Whether a name in a vault is of a file, as far as listing it tells: some file systems won't
    /// say the kind, which reading it does.
    pub(super) fn listed(kind: FileType, name: &str) -> bool {
        matches!(kind, FileType::RegularFile | FileType::Unknown) && name != "." && name != ".."
    }

    /// Reads a regular file in `folder` without following a link, waiting on a pipe, or reading
    /// more than [`MOST`].
    pub fn read_file(folder: &OwnedFd, name: impl rustix::path::Arg) -> Result<Vec<u8>> {
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        read_opened(openat(folder, name, flags, Mode::empty())?, MOST)
    }

    /// Reads the regular file at `path`, through any link to it (a user's own, as a dotfiles
    /// manager makes), never waiting on a pipe or a device, and never past `most` bytes. Every
    /// file Yin reads on its way to a review is read so: whatever is there, the review starts.
    pub fn read_path(path: &Path, most: u64) -> Result<Vec<u8>> {
        read_opened(open(path, OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK, Mode::empty())?, most)
    }

    fn read_opened(opened: OwnedFd, most: u64) -> Result<Vec<u8>> {
        let stat = fstat(&opened)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(Error::new(ErrorKind::InvalidInput, "not a file"));
        }
        #[allow(clippy::unnecessary_cast)] // its type differs between systems
        if stat.st_size as u64 > most {
            return Err(Error::new(ErrorKind::InvalidData, "larger than expected"));
        }
        let mut bytes = Vec::new();
        File::from(opened).take(most + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > most {
            return Err(Error::new(ErrorKind::InvalidData, "larger than expected"));
        }
        Ok(bytes)
    }

    /// The vault `kind` in `candidate`, made if need be. Refused when a folder it would be made
    /// in is `root` or in it (checked before anything is made there), or when one of its own is
    /// not the user's.
    fn reach(candidate: &Candidate, kind: &str, root: &Root) -> Result<OwnedFd> {
        let parent = &candidate.parent;
        if !parent.is_absolute() {
            return Err(Error::new(ErrorKind::InvalidInput, "not an absolute path"));
        }
        let exists = parent.ancestors().find(|dir| dir.is_dir()).ok_or(ErrorKind::NotFound)?;
        let mut at = passing(None, exists, PASS)?;
        root.refuse(&at)?;
        for part in parent.strip_prefix(exists).map_err(Error::other)?.components() {
            let Component::Normal(part) = part else { return Err(ErrorKind::InvalidInput.into()) };
            at = enter(&at, part, Mode::from_raw_mode(0o777), PASS, root)?;
        }
        let me = me();
        for (part, flags) in [(candidate.own.as_os_str(), PASS), (OsStr::new(kind), FOLDER)] {
            at = enter(&at, part, Mode::from_raw_mode(0o700), flags, root)?;
            if fstat(&at)?.st_uid != me {
                return Err(Error::new(ErrorKind::PermissionDenied, "another user's folder"));
            }
        }
        // The user's alone: not left readable by others.
        if fstat(&at)?.st_mode & 0o077 != 0 {
            fchmod(&at, Mode::from_raw_mode(0o700))?;
        }
        Ok(at)
    }

    /// The folder `part` in `at` (a folder checked already), made if need be, opened with
    /// `flags`, and checked.
    fn enter(at: &OwnedFd, part: &OsStr, mode: Mode, flags: OFlags, root: &Root) -> Result<OwnedFd> {
        match mkdirat(at, part, mode) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let entered = passing(Some(at), Path::new(part), flags | links(at))?;
        root.refuse(&entered)?;
        Ok(entered)
    }

    /// Whether a link in `folder` is followed: only where nobody but the user (or the system)
    /// could have put it there; else, and when that can't be told, it is not.
    fn links(folder: &OwnedFd) -> OFlags {
        let me = me();
        match fstat(folder) {
            Ok(stat) if (stat.st_uid == me || stat.st_uid == 0) && stat.st_mode & 0o022 == 0 => OFlags::empty(),
            _ => OFlags::NOFOLLOW,
        }
    }

    /// The repository under review, as each folder is checked against it.
    struct Root {
        id: Id,
        #[cfg(any(target_os = "linux", target_os = "android"))]
        mounts: Vec<mounts::Mount>,
        #[cfg(any(target_os = "linux", target_os = "android"))]
        place: Option<mounts::Place>,
    }

    impl Root {
        fn of(path: &Path) -> Result<Root> {
            let id = id(&stat(path)?);
            #[cfg(any(target_os = "linux", target_os = "android"))]
            {
                let mounts = mounts::read();
                let place = passing(None, path, PASS).ok().and_then(|root| mounts::place(&mounts, &root));
                Ok(Root { id, mounts, place })
            }
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            Ok(Root { id })
        }

        /// Fails when `folder` is the root or in it: judged by what the folders are, walking up
        /// from it through `..`, which needs only leave to pass through each folder, not to list
        /// it; and on Linux, where it is in its file system too, as a folder mounted in a second
        /// place (a bind mount) leads up through `..` only from where it is mounted.
        fn refuse(&self, folder: &OwnedFd) -> Result<()> {
            let refused = || Err(Error::new(ErrorKind::PermissionDenied, "it is in the repository under review"));
            #[cfg(any(target_os = "linux", target_os = "android"))]
            if let Some(root) = &self.place
                && mounts::place(&self.mounts, folder).is_some_and(|place| mounts::within(&place, root))
            {
                return refused();
            }
            let mut up = PathBuf::from(".");
            let mut below = None;
            loop {
                let here = id(&statat(folder, &up, AtFlags::empty())?);
                if here == self.id {
                    return refused();
                }
                if below == Some(here) {
                    return Ok(());
                }
                below = Some(here);
                up.push("..");
            }
        }
    }

    /// Where a folder is in its file system, whatever it is mounted as: from the mount it is on
    /// (`/proc/self/mountinfo`), the file system's device, and the path from its top.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub(super) mod mounts {
        use std::ffi::OsString;
        use std::os::fd::{AsFd, AsRawFd};
        use std::os::unix::ffi::OsStringExt;
        use std::path::{Path, PathBuf};

        use rustix::fs::{AtFlags, StatxFlags, statx};

        #[derive(Debug, PartialEq)]
        pub struct Mount {
            pub id: u64,
            /// Its file system's device, as `major:minor`.
            pub device: String,
            /// The folder of the file system it shows.
            pub top: PathBuf,
            /// Where it shows it.
            pub at: PathBuf,
        }

        /// A device, and a path from its file system's top.
        pub type Place = (String, PathBuf);

        pub fn read() -> Vec<Mount> {
            std::fs::read_to_string("/proc/self/mountinfo").map(|text| parse(&text)).unwrap_or_default()
        }

        pub fn parse(text: &str) -> Vec<Mount> {
            text.lines()
                .filter_map(|line| {
                    let mut fields = line.split(' ');
                    let id = fields.next()?.parse().ok()?;
                    let _parent = fields.next()?;
                    let device = fields.next()?.to_string();
                    let top = unescape(fields.next()?);
                    let at = unescape(fields.next()?);
                    Some(Mount { id, device, top, at })
                })
                .collect()
        }

        /// A path with its spaces, tabs, newlines and backslashes written as octal escapes.
        fn unescape(field: &str) -> PathBuf {
            let bytes = field.as_bytes();
            let mut out = Vec::with_capacity(bytes.len());
            let mut at = 0;
            while at < bytes.len() {
                match bytes.get(at + 1..at + 4) {
                    Some(octal) if bytes[at] == b'\\' && octal.iter().all(|digit| (b'0'..=b'7').contains(digit)) => {
                        out.push(octal.iter().fold(0u8, |byte, digit| byte.wrapping_mul(8).wrapping_add(digit - b'0')));
                        at += 4;
                    }
                    _ => {
                        out.push(bytes[at]);
                        at += 1;
                    }
                }
            }
            PathBuf::from(OsString::from_vec(out))
        }

        /// Where the folder at `path`, as this process sees it, on the mount `id`, is.
        pub fn place_of(mounts: &[Mount], id: u64, path: &Path) -> Option<Place> {
            let mount = mounts.iter().find(|mount| mount.id == id)?;
            let rest = path.strip_prefix(&mount.at).ok()?;
            Some((mount.device.clone(), mount.top.join(rest)))
        }

        /// Where the folder held open is; None when that can't be told.
        pub fn place(mounts: &[Mount], folder: impl AsFd) -> Option<Place> {
            let folder = folder.as_fd();
            let found = statx(folder, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID).ok()?;
            if !StatxFlags::from_bits_retain(found.stx_mask).contains(StatxFlags::MNT_ID) {
                return None;
            }
            let path = std::fs::read_link(format!("/proc/self/fd/{}", folder.as_raw_fd())).ok()?;
            place_of(mounts, found.stx_mnt_id, &path)
        }

        /// Whether `place` is `root`, or in it.
        pub fn within(place: &Place, root: &Place) -> bool {
            place.0 == root.0 && place.1.starts_with(&root.1)
        }
    }
}

/// Without folder handles: checked by path, as well as paths allow.
#[cfg(not(unix))]
mod imp {
    use super::*;
    use std::fs::File;
    use std::io::{Read, Write};

    /// The file at `path`, to append to, made if need be: two opening it at once both have it.
    pub fn appended(path: &Path) -> Result<File> {
        std::fs::OpenOptions::new().append(true).create(true).open(path)
    }

    #[derive(Debug)]
    pub struct Vault {
        path: PathBuf,
    }

    impl Vault {
        pub fn open(kind: Kind, root: &Path) -> Result<Vault> {
            Vault::first(kind, root, Ok)
        }

        pub fn keep(kind: Kind, root: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
            Vault::first(kind, root, |vault| vault.write(name, bytes))
        }

        /// What `then` makes of the first vault it succeeds with; each one's reason, otherwise.
        fn first<T>(kind: Kind, root: &Path, then: impl Fn(Vault) -> Result<T>) -> Result<T> {
            let root = std::fs::canonicalize(root)?;
            let mut why = Vec::new();
            for candidate in candidates_for(kind) {
                let path = candidate.path(kind);
                let Some(exists) = path.ancestors().find(|dir| dir.is_dir()) else { continue };
                let real = std::fs::canonicalize(exists).map(|real| real.join(path.strip_prefix(exists).unwrap_or(&path)));
                let made = match real {
                    Ok(real) if real.starts_with(&root) => Err(Error::other("in the repository under review")),
                    Ok(_) => std::fs::create_dir_all(&path).and_then(|()| then(Vault { path: path.clone() })),
                    Err(error) => Err(error),
                };
                match made {
                    Ok(made) => return Ok(made),
                    Err(error) => why.push(format!("{}: {error}", path.display())),
                }
            }
            Err(none_would(why))
        }

        pub fn existing(kind: Kind) -> Vec<Vault> {
            candidates_for(kind)
                .iter()
                .filter(|candidate| candidate.parent.is_absolute())
                .map(|candidate| candidate.path(kind))
                .filter(|path| path.is_dir())
                .map(|path| Vault { path })
                .collect()
        }

        pub fn path(&self) -> &Path {
            &self.path
        }

        pub fn write(&self, name: &str, bytes: &[u8]) -> Result<PathBuf> {
            let file = self.path.join(checked(name)?);
            let temporary = self.path.join(format!(".{name}.{}.tmp", crate::random_token(12)));
            let written = File::create_new(&temporary)
                .and_then(|mut opened| opened.write_all(bytes).and_then(|()| opened.sync_all()))
                .and_then(|()| std::fs::rename(&temporary, &file));
            if written.is_err() {
                let _ = std::fs::remove_file(&temporary);
            }
            written.map(|()| file)
        }

        pub fn append(&self, name: &str) -> Result<File> {
            std::fs::OpenOptions::new().append(true).create(true).open(self.path.join(checked(name)?))
        }

        pub fn read(&self, name: &str) -> Result<Vec<u8>> {
            read_path(&self.path.join(checked(name)?), MOST)
        }

        pub fn existing_file(&self, name: &str) -> Result<File> {
            File::open(self.path.join(checked(name)?))
        }

        pub fn folder(&self, prefix: &str) -> Result<PathBuf> {
            let path = self.path.join(format!("{}{}", checked(prefix)?, crate::random_token(12)));
            std::fs::create_dir(&path)?;
            Ok(path)
        }

        pub fn is(&self, other: &Vault) -> bool {
            matches!((std::fs::canonicalize(&self.path), std::fs::canonicalize(&other.path)), (Ok(one), Ok(two)) if one == two)
        }

        pub fn remove(&self, name: &str) -> Result<()> {
            match std::fs::remove_file(self.path.join(checked(name)?)) {
                Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        }

        pub fn names(&self) -> Result<Vec<String>> {
            let mut names = Vec::new();
            for entry in std::fs::read_dir(&self.path)? {
                let entry = entry?;
                if entry.file_type()?.is_file()
                    && let Ok(name) = entry.file_name().into_string()
                {
                    names.push(name);
                }
            }
            Ok(names)
        }
    }

    pub fn read_path(path: &Path, most: u64) -> Result<Vec<u8>> {
        let file = File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(Error::new(ErrorKind::InvalidInput, "not a file"));
        }
        if meta.len() > most {
            return Err(Error::new(ErrorKind::InvalidData, "larger than expected"));
        }
        let mut bytes = Vec::new();
        file.take(most + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > most {
            return Err(Error::new(ErrorKind::InvalidData, "larger than expected"));
        }
        Ok(bytes)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yin-vault-{name}-{}", crate::random_token(8)));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    /// Every path under `dir`, with its permissions: what a write there would change.
    fn contents(dir: &Path) -> Vec<(PathBuf, u32)> {
        let mut all = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(at) = stack.pop() {
            let meta = std::fs::symlink_metadata(&at).unwrap();
            all.push((at.clone(), meta.permissions().mode()));
            if meta.is_dir() {
                stack.extend(std::fs::read_dir(&at).unwrap().map(|entry| entry.unwrap().path()));
            }
        }
        all.sort();
        all
    }

    fn candidate(parent: &Path) -> Candidate {
        Candidate { parent: parent.to_path_buf(), own: "yin".into() }
    }

    #[test]
    fn a_vault_is_never_in_the_repository_under_review_and_nothing_is_made_or_changed_there() {
        let base = scratch("repository");
        let elsewhere = base.join("runtime");
        // A state folder in the repository under review (a home folder kept in Git), not made yet.
        let repo = base.join("home");
        std::fs::create_dir_all(&repo).unwrap();
        let before = contents(&repo);
        let vault = Vault::open_in(&[candidate(&repo.join(".local/state")), candidate(&elsewhere)], Kind::Unsent, &repo).unwrap();
        let file = vault.write("r.md", b"feedback").unwrap();
        assert!(file.starts_with(&elsewhere));
        assert_eq!(std::fs::read(&file).unwrap(), b"feedback");
        assert_eq!(contents(&repo), before);
        // Yin's own folder, or its kind's, is the repository: refused before anything is made in
        // it, and no folder's mode is changed, whether the kind's folder is there yet or not.
        for (made, root) in [("own/yin", "own/yin"), ("kind/yin/unsent", "kind/yin/unsent"), ("open/yin/unsent", "open/yin")] {
            let at = base.join(made);
            std::fs::create_dir_all(&at).unwrap();
            std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
            let top = base.join(made.split('/').next().unwrap());
            let before = contents(&top);
            assert!(Vault::open_in(&[candidate(&top)], Kind::Unsent, &base.join(root)).is_err(), "{made}");
            assert_eq!(contents(&top), before, "{made}");
        }
        // Another repository is no matter: only the one under review is kept out of.
        let other = base.join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        assert!(Vault::open_in(&[candidate(&other)], Kind::Unsent, &repo).unwrap().path().starts_with(&other));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_folder_the_user_may_pass_through_but_not_list_is_no_reason_to_go_elsewhere() {
        let base = scratch("pass");
        let locked = base.join("locked");
        std::fs::create_dir_all(locked.join("state")).unwrap();
        std::fs::create_dir_all(base.join("next")).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o100)).unwrap();
        let opened =
            Vault::open_in(&[candidate(&locked.join("state")), candidate(&base.join("next"))], Kind::Unsent, &base.join("next"));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(opened.unwrap().path().starts_with(locked.join("state")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_link_the_user_made_is_followed_and_what_it_leads_to_is_checked() {
        let base = scratch("dotfiles");
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        // The state folder's `yin` a link to a folder of the user's, as a dotfiles manager makes.
        let (state, kept) = (base.join("state"), base.join("dotfiles/yin"));
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        std::os::unix::fs::symlink(&kept, state.join("yin")).unwrap();
        let vault = Vault::open_in(&[candidate(&state), candidate(&base.join("fallback"))], Kind::Unsent, &repo).unwrap();
        assert!(vault.path().starts_with(&state));
        vault.write("r.md", b"x").unwrap();
        assert_eq!(std::fs::read(kept.join("unsent/r.md")).unwrap(), b"x");
        assert_eq!(Vault::existing_in(&[candidate(&state)], Kind::Unsent).len(), 1);
        // The same link, with the repository under review where it leads: not that one.
        let fallback = base.join("fallback");
        let vault = Vault::open_in(&[candidate(&state), candidate(&fallback)], Kind::Unsent, &base.join("dotfiles")).unwrap();
        assert!(vault.path().starts_with(&fallback));
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// Where a folder can be opened only to pass through: elsewhere, it is opened to be listed,
    /// which a folder that can't be listed refuses.
    #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
    #[test]
    fn a_place_the_user_may_pass_through_but_not_list_is_still_used_and_searched() {
        let base = scratch("unlisted");
        let (locked, next) = (base.join("locked"), base.join("next"));
        std::fs::create_dir_all(locked.join("yin/unsent")).unwrap();
        std::fs::write(locked.join("yin/unsent/old.md"), b"x").unwrap();
        std::fs::create_dir_all(&next).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o100)).unwrap();
        let places = [candidate(&locked), candidate(&next)];
        let opened = Vault::open_in(&places, Kind::Unsent, &next).map(|vault| vault.path().to_path_buf());
        let found: Vec<_> = Vault::existing_in(&places, Kind::Unsent).iter().map(|vault| vault.read("old.md").is_ok()).collect();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(opened.unwrap().starts_with(&locked));
        assert_eq!(found, [true]);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_folder_mounted_in_a_second_place_is_where_it_really_is() {
        use imp::mounts::{parse, place_of, within};
        // A home folder kept in Git, its state folder bind-mounted (as impermanence does) from in
        // it; and a second subvolume of the same file system, with a space in a name.
        let mounts = parse(concat!(
            "49 1 0:31 / / rw - btrfs /dev/a rw\n",
            "60 49 0:31 /@home /home rw - btrfs /dev/a rw\n",
            "61 60 0:31 /@home/u/dots/state /home/u/.local/state rw - btrfs /dev/a rw\n",
            "62 49 0:40 / /run/user/1 rw - tmpfs tmpfs rw\n",
            "63 60 0:31 /@home/u/my\\040files /home/u/mine rw - btrfs /dev/a rw\n",
        ));
        assert_eq!(mounts.len(), 5);
        let place = |id, path: &str| place_of(&mounts, id, Path::new(path)).unwrap();
        let root = place(60, "/home/u/dots");
        assert_eq!(root, ("0:31".to_string(), PathBuf::from("/@home/u/dots")));
        // The state folder, by the path it is mounted at, is in the repository.
        assert!(within(&place(61, "/home/u/.local/state/yin"), &root));
        assert!(within(&place(61, "/home/u/.local/state"), &root));
        // Not a folder beside it, nor one of another file system, nor one with a longer name.
        assert!(!within(&place(60, "/home/u/dotsy"), &root));
        assert!(!within(&place(62, "/run/user/1/yin"), &root));
        assert!(!within(&place(49, "/home/u/dots"), &root));
        assert_eq!(place(63, "/home/u/mine/a").1, PathBuf::from("/@home/u/my files/a"));
        // A mount it can't find, or a path not under where the mount shows: nothing is told.
        assert!(place_of(&mounts, 99, Path::new("/x")).is_none());
        assert!(place_of(&mounts, 62, Path::new("/home/u")).is_none());
    }

    #[test]
    fn another_users_folder_is_never_used_nor_changed_nor_read() {
        let base = scratch("owner");
        let (theirs, next, repo) = (base.join("theirs"), base.join("next"), base.join("repo"));
        std::fs::create_dir_all(theirs.join("yin/unsent")).unwrap();
        std::fs::set_permissions(theirs.join("yin/unsent"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(theirs.join("yin/unsent/r.md"), b"theirs").unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        let before = contents(&theirs);
        // Taken for another user, every folder already there is someone else's.
        imp::AS.with(|me| me.set(Some(rustix::process::geteuid().as_raw() + 1)));
        let places = [candidate(&theirs), candidate(&next)];
        let opened = Vault::open_in(&places, Kind::Unsent, &repo);
        let found = Vault::existing_in(&places, Kind::Unsent).len();
        imp::AS.with(|me| me.set(None));
        assert!(opened.is_err());
        assert_eq!(found, 0);
        assert_eq!(contents(&theirs), before);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_system_that_wont_say_what_a_name_is_still_has_its_files_listed() {
        use rustix::fs::FileType;
        assert!(imp::listed(FileType::Unknown, "r.md"));
        assert!(imp::listed(FileType::RegularFile, "r.md"));
        assert!(!imp::listed(FileType::Directory, "r.md"));
        assert!(!imp::listed(FileType::Symlink, "r.md"));
        assert!(!imp::listed(FileType::Unknown, ".."));
    }

    #[test]
    fn what_cannot_be_kept_in_one_place_is_kept_in_the_next_and_found_there() {
        let base = scratch("keep");
        let (broken, next, repo) = (base.join("broken"), base.join("next"), base.join("repo"));
        std::fs::create_dir_all(&repo).unwrap();
        // Its first place can be reached, but not written in: a folder of the name the file takes.
        std::fs::create_dir_all(broken.join("yin/unsent/r.md")).unwrap();
        let places = [candidate(&broken), candidate(&next)];
        let file = Vault::keep_in(&places, Kind::Unsent, &repo, "r.md", b"x").unwrap();
        assert!(file.starts_with(&next));
        let found: Vec<_> =
            Vault::existing_in(&places, Kind::Unsent).iter().filter_map(|vault| vault.read("r.md").ok()).collect();
        assert_eq!(found, [b"x".to_vec()]);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn what_was_kept_is_found_in_every_place_each_once_and_finding_it_makes_nothing() {
        let base = scratch("found");
        let (first, second, repo) = (base.join("first"), base.join("second"), base.join("repo"));
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&first).unwrap();
        // Kept in the second place; the first has no vault yet.
        Vault::open_in(&[candidate(&second)], Kind::Unsent, &repo).unwrap().write("r.md", b"x").unwrap();
        let before = contents(&base);
        let places = [candidate(&first), candidate(&second), candidate(&second)];
        let found = Vault::existing_in(&places, Kind::Unsent);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].read("r.md").unwrap(), b"x");
        assert_eq!(contents(&base), before);
        // A place given relative to wherever Yin runs (with HOME unset, say) is no place at all.
        let cwd = std::env::current_dir().unwrap();
        let relative: PathBuf =
            cwd.components().skip(1).map(|_| Component::ParentDir).collect::<PathBuf>().join(second.strip_prefix("/").unwrap());
        assert!(relative.is_relative() && relative.canonicalize().unwrap() == second.canonicalize().unwrap());
        assert!(Vault::existing_in(&[candidate(&relative)], Kind::Unsent).is_empty());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_link_in_its_way_leads_nowhere() {
        let base = scratch("link");
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join("docs")).unwrap();
        std::fs::set_permissions(repo.join("docs"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let state = base.join("state");
        std::fs::create_dir_all(state.join("yin")).unwrap();
        // Its own folder a link into the repository: refused, and the folder's mode is as it was.
        std::os::unix::fs::symlink(repo.join("docs"), state.join("yin/unsent")).unwrap();
        // A link in a folder others may write in, as the temporary one: not followed, wherever to.
        std::fs::create_dir_all(base.join("other/yin")).unwrap();
        std::fs::set_permissions(base.join("other/yin"), std::fs::Permissions::from_mode(0o1777)).unwrap();
        std::fs::create_dir_all(base.join("mine")).unwrap();
        std::os::unix::fs::symlink(base.join("mine"), base.join("other/yin/unsent")).unwrap();
        let before = contents(&repo);
        let fallback = base.join("fallback");
        let places = [candidate(&state), candidate(&base.join("other")), candidate(&fallback)];
        let vault = Vault::open_in(&places, Kind::Unsent, &repo).unwrap();
        assert!(vault.path().starts_with(&fallback));
        vault.write("r.md", b"x").unwrap();
        assert_eq!(contents(&repo), before);
        assert!(std::fs::read_dir(base.join("mine")).unwrap().next().is_none());
        // Nor is what was kept looked for through one others could have put there.
        let found = Vault::existing_in(&places, Kind::Unsent);
        assert!(found.iter().all(|vault| !vault.path().starts_with(base.join("other"))));
        assert_eq!(found.len(), 2);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_made_by_two_at_once_is_had_by_both() {
        let base = scratch("together");
        let repo = scratch("unrelated");
        let vault = Vault::open_in(&[candidate(&base)], Kind::Codex, &repo).unwrap();
        for round in 0..200 {
            let name = format!("{round}.log");
            let start = std::sync::Barrier::new(4);
            std::thread::scope(|scope| {
                // By name in a vault, and by path.
                let each: Vec<_> = (0..4)
                    .map(|one| {
                        let (name, start, vault, base) = (&name, &start, &vault, &base);
                        scope.spawn(move || {
                            start.wait();
                            if one % 2 == 0 { vault.append(name).map(drop) } else { appended(&base.join(name)).map(drop) }
                        })
                    })
                    .collect();
                for one in each {
                    one.join().unwrap().unwrap();
                }
            });
        }
        std::fs::remove_dir_all(&base).unwrap();
        std::fs::remove_dir_all(&repo).unwrap();
    }

    #[test]
    fn its_folder_and_files_are_the_users_alone_and_names_stay_inside_it() {
        let base = scratch("private");
        std::fs::create_dir_all(base.join("yin/codex")).unwrap();
        std::fs::set_permissions(base.join("yin/codex"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let repo = scratch("unrelated");
        let vault = Vault::open_in(&[candidate(&base)], Kind::Codex, &repo).unwrap();
        std::fs::remove_dir_all(&repo).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&base.join("yin/codex")), 0o700);
        let file = vault.write("t.md", b"x").unwrap();
        assert_eq!(mode(&file), 0o600);
        drop(vault.append("t.log").unwrap());
        assert_eq!(mode(&base.join("yin/codex/t.log")), 0o600);
        let mut names = vault.names().unwrap();
        names.sort();
        assert_eq!(names, ["t.log", "t.md"]);
        for name in ["../x", "a/b", "..", "", "/etc/passwd"] {
            assert!(vault.write(name, b"x").is_err(), "{name}");
            assert!(vault.read(name).is_err(), "{name}");
        }
        // A pipe in it is not waited on.
        let fifo = base.join("yin/codex/pipe");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        assert!(vault.read("pipe").is_err());
        vault.remove("t.md").unwrap();
        vault.remove("t.md").unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }
}
