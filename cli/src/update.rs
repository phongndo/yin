//! `yin update`: one command however Yin was installed. Its package manager
//! does the upgrade where there is one; otherwise the install script does, from
//! the latest release. The new version then writes its own harness files, which
//! the next review would otherwise do, for the harnesses the user chose before:
//! an update never asks again.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::channel::{self, Channel};
use crate::install::{bin_path, copied_from, home_dir};

const SCRIPT: &str = "https://github.com/phongndo/yin/releases/latest/download/install.sh";
const LATEST: &str = "https://github.com/phongndo/yin/releases/latest";

pub const HELP: &str = "Usage: yin update [--check]

Updates Yin with whatever installed it: Homebrew, mise, or the install script
for npm and script installs. Your harnesses keep the choices you made at
install.

  --check   Only say whether a newer version is out";

/// The latest release's version, from where GitHub redirects its latest page.
fn latest() -> Option<String> {
    let url = std::env::var("YIN_LATEST_URL").unwrap_or_else(|_| LATEST.into());
    let output = Command::new("curl")
        .args(["-fsSLI", "--retry", "1", "--max-time", "5", "-o", "/dev/null", "-w", "%{url_effective}", &url])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let effective = String::from_utf8(output.stdout).ok()?;
    let tag = effective.trim().rsplit_once("/releases/tag/")?.1;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    is_version(version).then(|| version.to_string())
}

/// Whether text is a release's version: three numbers.
fn is_version(text: &str) -> bool {
    text.split('.').count() == 3 && text.split('.').all(|part| part.parse::<u64>().is_ok())
}

/// Whether one version is newer than another, part by part.
fn newer(than: &str, version: &str) -> bool {
    let parts = |text: &str| text.split('.').map(|part| part.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parts(version) > parts(than)
}

/// The version a yin says it is.
fn version_of(bin: &Path) -> Option<String> {
    let output = Command::new(bin).arg("--version").stderr(Stdio::null()).output().ok()?;
    Some(String::from_utf8(output.stdout).ok()?.trim().to_string()).filter(|text| !text.is_empty())
}

fn run(program: &Path, args: &[String]) -> Result<(), String> {
    run_in(program, args, None)
}

/// `run`, with mise keeping what it looks up in `mise_cache` instead of its own cache.
fn run_in(program: &Path, args: &[String], mise_cache: Option<&Path>) -> Result<(), String> {
    // Not where the user is: a project there may configure the package manager.
    let mut command = Command::new(program);
    if let Some(cache) = mise_cache {
        command.env("MISE_CACHE_DIR", cache);
    }
    let status = command.args(args).current_dir(home_dir()).status();
    let status = status.map_err(|error| format!("Could not run {}: {error}", program.display()))?;
    if status.success() { Ok(()) } else { Err(format!("{} {} failed.", program.display(), args.join(" "))) }
}

/// Fetches the whole script before running any of it.
fn run_script() -> Result<(), String> {
    let url = std::env::var("YIN_INSTALL_SCRIPT").unwrap_or_else(|_| SCRIPT.into());
    let output = Command::new("curl").args(["-fsSL", "--retry", "3", &url]).output();
    let output = output.map_err(|error| format!("Could not run curl: {error}"))?;
    if !output.status.success() {
        return Err(format!("Could not download {url}: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    // `--yes` reaches the new version's `yin install`: it keeps the last choice instead of asking.
    let mut shell = Command::new("sh")
        .args(["-s", "--", "--yes"])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|error| format!("Could not run sh: {error}"))?;
    if let Some(mut stdin) = shell.stdin.take() {
        let _ = stdin.write_all(&output.stdout);
    }
    let status = shell.wait().map_err(|error| error.to_string())?;
    if status.success() { Ok(()) } else { Err("The install script failed.".into()) }
}

/// The yin that mise selects for the user, wherever its versions are.
fn mise_yin() -> Result<PathBuf, String> {
    let output = Command::new("mise").args(["which", "yin"]).current_dir(home_dir()).stderr(Stdio::null()).output();
    let path = output
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string());
    let path = path.filter(|path| !path.is_empty()).map(PathBuf::from);
    path.ok_or("mise selects no Yin for your home folder. Where it does, run: mise exec -- yin install".into())
}

pub fn update(args: &[String]) -> Result<(), String> {
    if let Some(other) = args.iter().find(|arg| *arg != "--check") {
        return Err(format!("Unknown option {other} for update. See: yin update --help"));
    }
    let check = !args.is_empty();
    // The binary updated, or only asked its version, is found in the home: one that can't be
    // found must not be stood in for, or another user's file could be run.
    crate::install::require_home()?;
    let bin = bin_path();
    let installed = bin.canonicalize().or_else(|_| std::env::current_exe().and_then(std::fs::canonicalize));
    let installed = installed.map_err(|error| error.to_string())?;
    // A copy is its package manager's too, where it came from one.
    let origin = copied_from().filter(|_| bin.exists());
    let channel = match (channel::of(&installed), origin) {
        (Channel::Unmanaged, Some(origin)) => channel::of(&origin),
        (channel, _) => channel,
    };
    let copied = channel::of(&installed) == Channel::Unmanaged;
    let from_nix = if copied {
        "Yin came from Nix. Run: nix run --refresh github:phongndo/yin -- install"
    } else {
        "Yin came from Nix. Update the profile or flake that has it; your harnesses follow."
    };
    // The installed one, which need not be the one running, as under npx.
    let current = version_of(&installed).filter(|version| is_version(version)).unwrap_or_else(|| crate::VERSION.into());
    // Only the script needs the latest version; a package manager knows its own.
    let lookup = check || channel == Channel::Unmanaged;
    let latest = if lookup { latest() } else { None };
    let behind = latest.as_deref().is_some_and(|latest| newer(&current, latest));
    match &latest {
        Some(latest) if behind => eprintln!("Yin {latest} is out; you have {current}."),
        Some(_) => eprintln!("Yin {current}, which you have, is the latest."),
        None if lookup => eprintln!("Could not look up the latest version of Yin."),
        None => {}
    }
    if check {
        if behind {
            eprintln!("{}", if channel == Channel::Nix { from_nix } else { "Run: yin update" });
        }
        return Ok(());
    }
    // The new version tells Yin's files from the user's by the record alone.
    crate::install::adopt_unrecorded();
    match &channel {
        // Nothing newer to fetch: the script would install the same version.
        Channel::Unmanaged if latest.is_some() && !behind => return Ok(()),
        // The script ends with the new version's own `yin install`.
        Channel::Unmanaged => return run_script(),
        Channel::Nix => return Err(from_nix.into()),
        Channel::Homebrew { .. } | Channel::Mise { .. } => {}
    }
    let command = channel.upgrade().ok_or("Update Yin with the package manager that installed it, then run its yin install.")?;
    eprintln!("Updating with: {}", command.join(" "));
    run(Path::new(&command[0]), &command[1..])?;
    let updated = || match &channel {
        Channel::Homebrew { prefix, formula } => Ok(prefix.join("opt").join(formula).join("bin/yin")),
        _ => mise_yin(),
    };
    let mut version = version_of(&updated()?);
    // Still behind the latest release: mise answered from what it looked up before the release
    // came out, which it keeps a while. Asked again with an empty cache of Yin's own, it looks
    // afresh, and the user's cache is left as it was.
    let newest = self::latest();
    let behind = |version: &str| newest.as_deref().is_some_and(|out| newer(version, out));
    if matches!(channel, Channel::Mise { .. })
        && version.as_deref().is_some_and(behind)
        && let Some(cache) = fresh_cache()
    {
        eprintln!("mise answered from what it knew before; asking it again.");
        let again = run_in(Path::new(&command[0]), &command[1..], Some(&cache));
        let _ = std::fs::remove_dir_all(&cache);
        again?;
        version = version_of(&updated()?);
    }
    match (&version, &newest) {
        (Some(version), _) if *version != current => eprintln!("Updated Yin from {current} to {version}."),
        // Behind even so: the manager holds the release back, which mise does for one younger
        // than its minimum_release_age, a choice of the user's that Yin leaves alone.
        (Some(version), Some(newest)) if behind(version) => {
            eprintln!("{}", held_back(&channel, &command, version, newest));
        }
        (Some(version), Some(_)) => eprintln!("Yin {version}, which you have, is the latest."),
        (Some(version), None) => eprintln!("Yin {version} is what {} has.", command[0]),
        (None, _) => {}
    }
    let updated = updated()?;
    run(&updated, &["install".into(), "--yes".into()])
}

/// An empty folder only this user can use, for mise to look things up in afresh.
fn fresh_cache() -> Option<PathBuf> {
    let dir = std::env::temp_dir().join(format!("yin-mise-{}", crate::random_token(12)));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&dir).ok().map(|()| dir)
}

/// Why a package manager left Yin behind the latest release, and how to take it anyway.
fn held_back(channel: &Channel, command: &[String], version: &str, latest: &str) -> String {
    let now = match channel {
        Channel::Mise { .. } => format!(
            " mise may hold back a release this new (its minimum_release_age); to take it now, run: {} --minimum-release-age 0s",
            command.join(" ")
        ),
        _ => " Try again in a while.".into(),
    };
    format!("Yin {latest} is out, but {} still has {version}.{now}", command[0])
}

#[cfg(test)]
mod tests {
    use super::{Channel, held_back, is_version, newer};

    #[test]
    fn says_how_to_take_a_release_the_manager_holds_back() {
        let mise = Channel::Mise { tool: "/h/.local/share/mise/installs/github-phongndo-yin".into(), inside: "yin".into() };
        let command: Vec<String> = ["mise", "upgrade", "github:phongndo/yin"].map(String::from).into();
        assert_eq!(
            held_back(&mise, &command, "0.5.0", "0.5.1"),
            "Yin 0.5.1 is out, but mise still has 0.5.0. mise may hold back a release this new (its \
             minimum_release_age); to take it now, run: mise upgrade github:phongndo/yin --minimum-release-age 0s"
        );
        let brew = Channel::Homebrew { prefix: "/opt/homebrew".into(), formula: "yin".into() };
        let command: Vec<String> = ["brew", "upgrade", "yin"].map(String::from).into();
        assert_eq!(
            held_back(&brew, &command, "0.5.0", "0.5.1"),
            "Yin 0.5.1 is out, but brew still has 0.5.0. Try again in a while."
        );
    }

    #[test]
    fn compares_versions_by_number() {
        assert!(newer("0.4.0", "0.10.0"));
        assert!(newer("0.4.0", "0.4.1"));
        assert!(!newer("0.4.0", "0.4.0"));
        assert!(!newer("1.0.0", "0.9.9"));
    }

    #[test]
    fn a_version_is_three_numbers() {
        assert!(is_version("0.10.2"));
        assert!(!is_version("0.10"));
        assert!(!is_version("v0.1.0"));
        assert!(!is_version("0.1.0-rc1"));
    }
}
