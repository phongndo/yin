//! Writing and removing the files Yin puts in the user's folders: each write in one step, so a
//! failure leaves the old file whole, and each removal tidying the folders Yin made for it.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use super::failed_at;
use super::record::Written;

/// Writes a file in one step: a new file beside it, synced, then renamed over it. The new one has
/// the old one's permissions before anything is in it, so a private file is never readable by
/// others on its way; a new file gets the umask's.
pub fn write_atomic(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = file.file_name().ok_or(ErrorKind::InvalidInput)?.to_string_lossy();
    let temporary = file.with_file_name(format!(".{name}.{}.tmp", crate::random_token(12)));
    let written = File::create_new(&temporary)
        .and_then(|mut new| {
            match std::fs::symlink_metadata(file) {
                Ok(old) if old.is_file() => new.set_permissions(old.permissions())?,
                _ => {}
            }
            new.write_all(bytes)?;
            new.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Replaces a file in its folder, made if need be. A link stays a link: its target is replaced.
pub fn replace_file(file: &Path, text: &str) -> std::io::Result<()> {
    let file = real_path(file);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_atomic(&file, text.as_bytes())
}

/// Where a file is or would be, following links in the folders that exist.
pub fn real_path(file: &Path) -> PathBuf {
    let (real, rest) = file
        .ancestors()
        .find_map(|dir| Some((dir.canonicalize().ok()?, file.strip_prefix(dir).ok()?)))
        .unwrap_or_else(|| (file.to_path_buf(), Path::new("")));
    if rest.as_os_str().is_empty() { real } else { real.join(rest) }
}

/// Removes a file of Yin's, forgets it, and tidies what it leaves: an emptied folder of Yin's own,
/// and a Python module's bytecode.
pub fn remove_ours(file: &Path, written: &mut Written) -> Result<(), String> {
    std::fs::remove_file(file).map_err(failed_at(file))?;
    written.remove(file);
    if file.extension().is_some_and(|extension| extension == "py") {
        prune_python_cache(file);
    }
    prune_yin_dirs(file);
    Ok(())
}

/// Skills and bundled plugins live in a folder of their own: the folders of it a file is in,
/// innermost first, for removing once empty.
pub fn yin_dirs(file: &Path) -> Vec<&Path> {
    let owned = file.ancestors().skip(1).filter(|dir| dir.ends_with("skills/yin") || dir.ends_with("plugins/yin")).last();
    file.ancestors().skip(1).take_while(|dir| owned.is_some_and(|owned| dir.starts_with(owned))).collect()
}

fn prune_yin_dirs(file: &Path) {
    for dir in yin_dirs(file) {
        let _ = std::fs::remove_dir(dir);
    }
}

/// Removes a module's PEP 3147 caches, including optimized bytecode (PEP 488), and nothing else.
fn prune_python_cache(module: &Path) {
    let cache = module.with_file_name("__pycache__");
    let Some(stem) = module.file_stem().and_then(|stem| stem.to_str()) else { return };
    if cache.is_symlink() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&cache) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(tag) = name.to_str().and_then(|n| n.strip_prefix(stem)?.strip_prefix('.')?.strip_suffix(".pyc")) else {
            continue;
        };
        let tag = match tag.split_once(".opt-") {
            Some((tag, opt)) if !opt.is_empty() && opt.bytes().all(|c| c.is_ascii_alphanumeric()) => tag,
            _ => tag,
        };
        let version = tag
            .strip_prefix("cpython-")
            .map(|v| v.strip_suffix('t').unwrap_or(v))
            .or_else(|| tag.strip_prefix("pypy")?.split_once("-pp").map(|(_, abi)| abi));
        if version.is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let _ = std::fs::remove_dir(cache);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yin-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_file_keeps_its_link_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("replace");
        let (real, link) = (dir.join("real.json"), dir.join("link.json"));
        std::fs::write(&real, "old").unwrap();
        std::fs::set_permissions(&real, PermissionsExt::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        replace_file(&link, "new").unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        assert_eq!(std::fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_leaves_the_old_file_and_no_other() {
        use std::os::unix::fs::PermissionsExt;
        // Root writes into any folder, so the failure this needs can't be made.
        if rustix::process::geteuid().is_root() {
            return;
        }
        let dir = scratch("atomic");
        let file = dir.join("kept.md");
        write_atomic(&file, b"old").unwrap();
        // A folder that takes no new file: the write fails before anything is renamed.
        std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o500)).unwrap();
        assert!(write_atomic(&file, b"new").is_err());
        std::fs::set_permissions(&dir, PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "old");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn removing_a_module_takes_its_bytecode_alone() {
        let dir = scratch("pycache");
        let (module, cache) = (dir.join("plugins/yin/__init__.py"), dir.join("plugins/yin/__pycache__"));
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(&module, "").unwrap();
        for name in ["__init__.cpython-314.pyc", "__init__.cpython-314.opt-1.pyc", "personal.cpython-314.pyc"] {
            std::fs::write(cache.join(name), "").unwrap();
        }
        let mut written = Written::new();
        written.insert(module.clone(), String::new());
        remove_ours(&module, &mut written).unwrap();
        assert!(written.is_empty());
        let left: Vec<_> = std::fs::read_dir(&cache).unwrap().flatten().map(|entry| entry.file_name()).collect();
        assert_eq!(left, ["personal.cpython-314.pyc"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
