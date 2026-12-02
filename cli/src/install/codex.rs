//! Codex's hook: the one entry Yin keeps in a file that is the user's (`hooks.json`), which
//! answers `$yin` before the model. Codex trusts hooks by their place and command, so Yin's
//! keeps its place and command across versions, and the user's never move.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::files::replace_file;
use super::{bin_path, env_dir, failed_at, home_dir, tilde};

/// The command Codex runs for every prompt. Codex trusts this exact line once,
/// so it must not change between versions.
fn codex_command() -> String {
    format!("'{}'{CODEX_HOOK}", bin_path().display().to_string().replace('\'', r"'\''"))
}

const CODEX_HOOK: &str = " hook codex";

/// What stays where Yin's hook was, when the user's follow it in its group.
const CODEX_PLACEHOLDER: &str = "true # where Yin's hook was; it keeps the trust in those after it";

pub fn codex_hooks_file() -> PathBuf {
    env_dir("CODEX_HOME", home_dir().join(".codex")).join("hooks.json")
}

/// Whether a hook is Yin's, wherever its binary was installed.
fn is_yin_hook(handler: &Value) -> bool {
    if handler["command"] == CODEX_PLACEHOLDER {
        return true;
    }
    let command = handler["command"].as_str().and_then(|command| command.strip_suffix(CODEX_HOOK));
    let name = command.and_then(|bin| Path::new(bin.trim_matches('\'')).file_name());
    name.is_some_and(|name| name == "yin" || name == "yin.exe")
}

/// Codex's hooks with Yin's added or removed, or None when nothing changes.
/// Other hooks keep their place: Codex remembers trust by position. So removing
/// Yin's leaves an empty group or a placeholder where others follow, and
/// adding it reuses one.
fn codex_hooks(text: &str, install: bool) -> Result<Option<String>, String> {
    let before: Value =
        if text.trim().is_empty() { json!({}) } else { serde_json::from_str(text).map_err(|error| error.to_string())? };
    let groups = before["hooks"]["UserPromptSubmit"].as_array();
    let had = groups.into_iter().flatten().filter_map(|group| group["hooks"].as_array()).flatten().any(is_yin_hook);
    if !had && !install {
        return Ok(None);
    }
    let mut root = before.clone();
    let hooks = root.as_object_mut().ok_or("not an object")?.entry("hooks").or_insert_with(|| json!({}));
    let hooks = hooks.as_object_mut().ok_or("hooks is not an object")?;
    let groups = hooks.entry("UserPromptSubmit").or_insert_with(|| json!([]));
    let groups = groups.as_array_mut().ok_or("UserPromptSubmit is not a list")?;

    let empty = json!({ "hooks": [] });
    // The first one stays, pointed at this binary; any other is a leftover.
    let first = groups
        .iter()
        .enumerate()
        .find_map(|(index, group)| Some((index, group["hooks"].as_array()?.iter().position(is_yin_hook)?)));
    for (index, group) in groups.iter_mut().enumerate() {
        let Some(handlers) = group["hooks"].as_array_mut() else { continue };
        for at in (0..handlers.len()).rev() {
            let followed = at + 1 < handlers.len();
            if !is_yin_hook(&handlers[at]) || (install && Some((index, at)) == first) {
                continue;
            }
            if followed {
                handlers[at]["command"] = CODEX_PLACEHOLDER.into();
            } else {
                handlers.remove(at);
            }
        }
        if let Some((_, at)) = first.filter(|(group, _)| install && *group == index) {
            handlers[at]["command"] = codex_command().into();
        }
    }
    let missing = install && first.is_none();
    if missing {
        let group = json!({ "hooks": [{ "type": "command", "command": codex_command(), "timeout": 30 }] });
        match groups.iter_mut().find(|group| **group == empty) {
            Some(place) => *place = group,
            None => groups.push(group),
        }
    }
    while had && groups.last() == Some(&empty) {
        groups.pop();
    }
    if groups.is_empty() {
        hooks.shift_remove("UserPromptSubmit");
    }
    if root == before {
        return Ok(None);
    }
    serde_json::to_string_pretty(&root).map(|text| Some(text + "\n")).map_err(|error| error.to_string())
}

/// Codex's hooks file, or None when there is none.
fn hooks_text() -> Result<Option<String>, String> {
    // Read on the way to every review: no pipe or device put there holds it up.
    let file = codex_hooks_file();
    match crate::vault::read_path(&file, 4 << 20) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|error| format!("{}: {error}", tilde(&file))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(failed_at(&file)(error)),
    }
}

/// Whether Codex's hooks hold anything of Yin's to remove, at whatever binary it points.
pub fn hooked() -> Result<bool, String> {
    let Some(text) = hooks_text()? else { return Ok(false) };
    let removed = codex_hooks(&text, false).map_err(|error| format!("{}: {error}", tilde(&codex_hooks_file())))?;
    Ok(removed.is_some())
}

/// Whether Codex runs this binary's hook, so that `$yin` opens a review.
pub fn hook_runs() -> Result<bool, String> {
    let Some(text) = hooks_text()? else { return Ok(false) };
    let root: Value = serde_json::from_str(&text).map_err(|error| format!("{}: {error}", tilde(&codex_hooks_file())))?;
    let groups = root["hooks"]["UserPromptSubmit"].as_array().into_iter().flatten();
    let mut handlers = groups.filter_map(|group| group["hooks"].as_array()).flatten();
    Ok(handlers.any(|handler| handler["command"] == codex_command()))
}

/// Adds or removes Codex's hook, and returns whether that changed anything.
pub fn update_codex(install: bool, dry_run: bool) -> Result<bool, String> {
    let file = codex_hooks_file();
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(failed_at(&file)(error)),
    };
    let updated = codex_hooks(&text, install).map_err(|error| format!("{}: {error}", tilde(&file)))?;
    if let Some(updated) = updated.as_ref().filter(|_| !dry_run) {
        // With nothing else in it, the file goes too.
        if !install && updated == "{\n  \"hooks\": {}\n}\n" && !file.is_symlink() {
            std::fs::remove_file(&file).map_err(failed_at(&file))?;
            return Ok(true);
        }
        replace_file(&file, updated).map_err(failed_at(&file))?;
    }
    Ok(updated.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_hooks_keep_everything_else_in_place() {
        let before = r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"z"}]}],"SessionStart":[]},"a":1}"#;
        let added = codex_hooks(before, true).unwrap().unwrap();
        let value: Value = serde_json::from_str(&added).unwrap();
        assert_eq!(value["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"], "z");
        assert_eq!(value["hooks"]["UserPromptSubmit"][1]["hooks"][0]["command"], codex_command());
        assert!(codex_hooks(&added, true).unwrap().is_none());
        let removed: Value = serde_json::from_str(&codex_hooks(&added, false).unwrap().unwrap()).unwrap();
        assert_eq!(removed.to_string(), before);
        let fresh = codex_hooks("", true).unwrap().unwrap();
        assert_eq!(codex_hooks(&fresh, false).unwrap().unwrap(), "{\n  \"hooks\": {}\n}\n");
        assert!(codex_hooks("[]", true).is_err());
    }

    /// The commands of every UserPromptSubmit group, in order.
    fn commands(text: &str) -> Vec<Vec<String>> {
        let value: Value = serde_json::from_str(text).unwrap();
        let groups = value["hooks"]["UserPromptSubmit"].as_array().unwrap().iter();
        groups
            .map(|group| group["hooks"].as_array().unwrap().iter().map(|h| h["command"].as_str().unwrap().into()).collect())
            .collect()
    }

    #[test]
    fn removing_the_codex_hook_moves_no_other() {
        let before =
            r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"command":"'/old/yin' hook codex"}]},{"hooks":[{"command":"z"}]}]}}"#;
        let removed = codex_hooks(before, false).unwrap().unwrap();
        assert_eq!(commands(&removed), [vec![], vec!["z".to_string()]]);
        assert!(codex_hooks(&removed, false).unwrap().is_none());
        assert_eq!(commands(&codex_hooks(&removed, true).unwrap().unwrap()), [[codex_command()], ["z".into()]]);
    }

    #[test]
    fn one_codex_hook_however_often_the_binary_moves() {
        let before = r#"{"hooks":{"UserPromptSubmit":[
            {"hooks":[{"command":"'/a/yin' hook codex"},{"command":"z"}]},
            {"hooks":[{"command":"'/b/yin' hook codex"}]}]}}"#;
        let installed = codex_hooks(before, true).unwrap().unwrap();
        assert_eq!(commands(&installed), [[codex_command(), "z".into()]]);
        // z's place in its group is part of what Codex trusts.
        let removed = codex_hooks(&installed, false).unwrap().unwrap();
        assert_eq!(commands(&removed), [[CODEX_PLACEHOLDER, "z"]]);
        assert!(codex_hooks(&removed, false).unwrap().is_none());
        assert_eq!(codex_hooks(&removed, true).unwrap().unwrap(), installed);
        let last = r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"command":"z"},{"command":"'/a/yin' hook codex"}]}]}}"#;
        assert_eq!(commands(&codex_hooks(last, false).unwrap().unwrap()), [["z"]]);
        let theirs = r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"command":"not-yin hook codex"}]}]}}"#;
        assert!(codex_hooks(theirs, false).unwrap().is_none());
    }
}
