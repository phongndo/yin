//! Adds `/yin` to the supported agent harnesses on this machine (Claude Code,
//! Codex, Pi, Oh My Pi, OpenCode 2, Amp and Hermes) that the user picks, each
//! opening reviews without a model turn. Those left out are remembered, so an
//! install or update without questions leaves them out again. Codex's
//! hooks.json is the only shared file changed, by one entry.
//!
//! Everything runs `~/.local/bin/yin`, by its full path: a harness may have
//! been started without the user's PATH. That file is a link where a package
//! manager keeps a path to its current version, so the manager's upgrades reach
//! every harness. After an upgrade the next review brings the files up to date
//! (`refresh`), but only those still as Yin wrote them.
//!
//! What is Yin's is known only from its record (`record`): every release kept
//! one, so a file Yin has no record of is the user's, whatever it says.

mod binary;
mod cli;
mod codex;
mod files;
mod harnesses;
mod record;
mod refresh;
mod setup;

use std::fs::File;
use std::path::{Path, PathBuf};

use crate::server::state_dir;

pub use cli::{INSTALL_HELP, parse_install, status};
pub use files::write_atomic;
pub use record::copied_from;
pub use refresh::refresh;
pub use setup::{install, uninstall};

/// An absolute folder from the environment. A relative one would be read against wherever Yin
/// runs, often the repository under review, which Yin never writes to; the XDG spec ignores them too.
fn absolute_env(name: &str) -> Option<PathBuf> {
    absolute(std::env::var_os(name))
}

fn absolute(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|path| path.is_absolute())
}

fn env_dir(name: &str, fallback: PathBuf) -> PathBuf {
    absolute_env(name).unwrap_or(fallback)
}

/// What stands for a home that can't be found: a folder no user but root can make, so nothing is
/// ever found there and nothing written. Never where Yin runs, nor a shared folder such as /tmp,
/// where another user could leave a `yin` for Yin to run.
const NO_HOME: &str = "/nonexistent";

/// The user's home: HOME, or with none, the account's own from /etc/passwd. A HOME that is not an
/// absolute path is a mistake to say so about, not to work around.
pub fn home_dir() -> PathBuf {
    let home = match std::env::var_os("HOME").filter(|home| !home.is_empty()) {
        Some(home) => absolute(Some(home)),
        None => account_home(),
    };
    home.unwrap_or_else(|| PathBuf::from(NO_HOME))
}

/// This account's home as /etc/passwd has it (`name:password:uid:gid:about:home:shell`).
#[cfg(unix)]
fn account_home() -> Option<PathBuf> {
    let uid = rustix::process::getuid().as_raw().to_string();
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    let home =
        passwd.lines().map(|line| line.split(':').collect::<Vec<_>>()).find(|fields| fields.get(2) == Some(&uid.as_str()))?;
    Some(PathBuf::from(home.get(5)?)).filter(|home| home.is_absolute())
}

#[cfg(not(unix))]
fn account_home() -> Option<PathBuf> {
    None
}

/// Whether there is a home to set Yin up in, or update it in: what the harnesses read is there,
/// and so is the binary they run.
pub fn require_home() -> Result<(), String> {
    if home_dir() == Path::new(NO_HOME) {
        return Err("HOME is not set to an absolute path, so Yin can't find your home folder.".into());
    }
    Ok(())
}

pub fn bin_path() -> PathBuf {
    let dir = env_dir("YIN_BIN_DIR", home_dir().join(".local/bin"));
    dir.join(if cfg!(windows) { "yin.exe" } else { "yin" })
}

/// A path as the user would write it, under `~` when it is in their home.
fn tilde(path: &Path) -> String {
    match path.strip_prefix(home_dir()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// What went wrong with a file, saying which.
fn failed_at(file: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |error| format!("{}: {error}", tilde(file))
}

/// One install, refresh or uninstall at a time, for as long as the file is held.
fn lock_file() -> std::io::Result<File> {
    std::fs::create_dir_all(state_dir())?;
    File::options().create(true).append(true).open(lock_path())
}

fn lock_path() -> PathBuf {
    state_dir().join("install.lock")
}

/// The folder of the installed binary, when it is not on the PATH.
fn bin_dir_off_path() -> Option<PathBuf> {
    let dir = bin_path().parent().map(Path::to_path_buf).unwrap_or_default();
    let path = std::env::var_os("PATH").unwrap_or_default();
    (!std::env::split_paths(&path).any(|entry| entry == dir)).then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_folder_from_the_environment_is_ignored() {
        assert_eq!(absolute(Some("relative/dir".into())), None);
        assert_eq!(absolute(Some("".into())), None);
        assert_eq!(absolute(Some("/absolute/dir".into())), Some(PathBuf::from("/absolute/dir")));
        assert_eq!(absolute(None), None);
        assert!(home_dir().is_absolute());
    }
}
