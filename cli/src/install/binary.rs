//! The binary every harness runs, at `~/.local/bin/yin`: a link to where a package manager keeps
//! its current version, so the manager's upgrades reach every harness, or else a copy.

use std::path::{Path, PathBuf};

use crate::channel;

/// How the installed binary comes to be where everything runs it.
#[derive(Debug, PartialEq)]
pub enum Placement {
    Kept,
    Linked(PathBuf),
    Copied(PathBuf),
}

/// `me` is this binary's real path.
pub fn placement(me: &Path, bin: &Path) -> Placement {
    if bin.canonicalize().is_ok_and(|real| real == me) {
        return Placement::Kept;
    }
    match channel::of(me).stable(me) {
        Some(stable) => Placement::Linked(stable),
        // Releases are self-contained, so a copy outlives even `nix run`.
        None => Placement::Copied(me.to_path_buf()),
    }
}

/// Whether a path is free for the binary: nothing is there, or a Yin is.
pub fn holds_yin(bin: &Path) -> bool {
    match std::fs::read(bin) {
        Ok(bytes) => memchr::memmem::find(&bytes, crate::ABOUT.as_bytes()).is_some(),
        // A link whose package manager has gone.
        Err(_) => match std::fs::read_link(bin) {
            Ok(to) => to.file_name() == bin.file_name(),
            Err(_) => !bin.exists(),
        },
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
pub fn place_binary(placement: &Placement, bin: &Path) -> std::io::Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn the_binary_is_linked_to_its_manager_or_copied() {
        let dir = std::env::temp_dir().join(format!("yin-place-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = dir.canonicalize().unwrap();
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
        // A Yin is known by what it says it is; another program is not.
        assert!(!holds_yin(&bin));
        std::fs::write(&bin, format!("\0\0{}\0", crate::ABOUT)).unwrap();
        assert!(holds_yin(&bin));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
