//! The harnesses Yin sets up, as one table, and the adapter (`cli/harness/`) it writes for each.
//! Every harness opens a review the same way: its `/yin` command runs `yin review` beside the
//! session, outside any model turn, and sends the feedback back as the user's message. Codex runs
//! no code of its own, so a prompt hook (`codex.rs`) does that for it. Codex offers in its `$` list
//! only skills, so Yin writes one there that the model may not take up by itself: picked, `$yin`
//! still goes to the hook, which answers it before the model sees it.

use std::path::{Path, PathBuf};

use super::{bin_path, env_dir};

/// What sets one harness apart. Everything else about it is in the files `targets` lists.
pub struct Harness {
    pub name: &'static str,
    /// Its name in `--only` and `--without`.
    pub slug: &'static str,
    /// What the user types.
    pub command: &'static str,
    /// Whether Codex's prompt hook comes and goes with it.
    pub hook: bool,
    /// What the user has left to do after its first install.
    pub first_note: Option<&'static str>,
    /// Why it may have no folder of its own here; the others always do.
    pub missing: Option<&'static str>,
}

const fn harness(name: &'static str, slug: &'static str, command: &'static str) -> Harness {
    Harness { name, slug, command, hook: false, first_note: None, missing: None }
}

/// Every harness Yin knows, in the order it lists them.
pub const HARNESSES: [Harness; 7] = [
    harness("Claude Code", "claude", "/yin"),
    Harness { hook: true, ..harness("Codex", "codex", "$yin") },
    harness("Pi", "pi", "/yin"),
    Harness { missing: Some("it is Pi's, or OMP_PROFILE is not a valid name."), ..harness("Oh My Pi", "omp", "/yin") },
    harness("OpenCode", "opencode", "/yin"),
    harness("Amp", "amp", "/yin"),
    Harness { first_note: Some("run `hermes plugins enable yin`"), ..harness("Hermes", "hermes", "/yin") },
];

fn known(slug: &str) -> &'static Harness {
    HARNESSES.iter().find(|harness| harness.slug == slug).expect("a harness in the table")
}

/// One harness as set up on this machine.
pub struct Target {
    pub harness: &'static Harness,
    /// The folder that shows this harness is installed.
    pub home: PathBuf,
    pub files: Vec<(PathBuf, String)>,
    /// Where earlier versions installed this; removed so it isn't offered twice.
    pub replaces: Vec<PathBuf>,
}

impl Target {
    fn new(slug: &str, home: PathBuf, files: Vec<(PathBuf, String)>, replaces: Vec<PathBuf>) -> Target {
        Target { harness: known(slug), home, files, replaces }
    }
}

/// Oh My Pi interprets PI_CONFIG_DIR relative to home, even with a leading slash.
fn omp_agent_dir(home: &Path) -> Option<PathBuf> {
    // Relative on purpose, so not `env_dir`, which takes only absolute folders.
    let config = std::env::var_os("PI_CONFIG_DIR").filter(|value| !value.is_empty()).map(PathBuf::from);
    let config = config.unwrap_or_else(|| ".omp".into());
    let mut root = home.to_path_buf();
    for part in config.components() {
        match part {
            std::path::Component::Normal(name) => root.push(name),
            std::path::Component::ParentDir => {
                root.pop();
            }
            _ => {}
        }
    }
    let profile = std::env::var("OMP_PROFILE").or_else(|_| std::env::var("PI_PROFILE")).unwrap_or_default();
    let profile = profile.trim();
    if profile.is_empty() || profile == "default" {
        return Some(env_dir("PI_CODING_AGENT_DIR", root.join("agent")));
    }
    // A named profile is a single directory, never a path supplied to join().
    if !profile.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        || !profile.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
        || profile.len() > 64
        || profile.ends_with('.')
    {
        return None;
    }
    Some(root.join("profiles").join(profile).join("agent"))
}

/// The harnesses on this machine, each with what Yin writes for it. Oh My Pi is left out where it
/// has no folder of its own.
pub fn targets(home: &Path) -> Vec<Target> {
    let xdg = env_dir("XDG_CONFIG_HOME", home.join(".config"));
    let claude = env_dir("CLAUDE_CONFIG_DIR", home.join(".claude"));
    let codex = env_dir("CODEX_HOME", home.join(".codex"));
    let pi = env_dir("PI_CODING_AGENT_DIR", home.join(".pi/agent"));
    let amp = xdg.join("amp");
    let hermes = env_dir("HERMES_HOME", home.join(".hermes"));
    let pi_adapter = || adapter(include_str!("../../harness/pi.ts"));
    let mut list = vec![
        Target::new(
            "claude",
            claude.clone(),
            vec![
                (claude.join("skills/yin/.claude-plugin/plugin.json"), include_str!("../../harness/claude/plugin.json").into()),
                (claude.join("skills/yin/hooks/hooks.json"), include_str!("../../harness/claude/hooks.json").into()),
                (claude.join("skills/yin/hooks/register.ts"), adapter(include_str!("../../harness/claude/register.ts"))),
            ],
            vec![claude.join("skills/yin/SKILL.md"), claude.join("skills/yin/skills/yin/SKILL.md")],
        ),
        // The hook is the user's file and kept apart (`codex.rs`); the skill only lists `$yin`.
        Target::new(
            "codex",
            codex,
            vec![
                (home.join(".agents/skills/yin/SKILL.md"), CODEX_SKILL.into()),
                (home.join(".agents/skills/yin/agents/openai.yaml"), CODEX_SKILL_POLICY.into()),
            ],
            vec![],
        ),
        Target::new("pi", pi.clone(), vec![(pi.join("extensions/yin.ts"), pi_adapter())], vec![pi.join("prompts/yin.md")]),
    ];
    if let Some(omp) = omp_agent_dir(home).filter(|dir| *dir != pi) {
        list.push(Target::new("omp", omp.clone(), vec![(omp.join("extensions/yin.ts"), pi_adapter())], vec![]));
    }
    list.extend([
        Target::new(
            "opencode",
            xdg.join("opencode"),
            vec![(xdg.join("opencode/plugins/yin.ts"), adapter(include_str!("../../harness/opencode.ts")))],
            vec![xdg.join("opencode/commands/yin.md")],
        ),
        Target::new(
            "amp",
            amp.clone(),
            vec![(amp.join("plugins/yin.ts"), adapter(include_str!("../../harness/amp.ts")))],
            vec![],
        ),
        Target::new(
            "hermes",
            hermes.clone(),
            vec![
                (hermes.join("plugins/yin/plugin.yaml"), include_str!("../../harness/hermes/plugin.yaml").into()),
                (hermes.join("plugins/yin/__init__.py"), adapter(include_str!("../../harness/hermes/__init__.py"))),
            ],
            vec![],
        ),
    ]);
    list
}

/// Codex's `$yin` in its list. The hook answers it before any model turn, so the model reads this
/// only when the hook did not run, and then must not run Yin itself.
const CODEX_SKILL: &str = "---
name: yin
description: Review the current changes in Yin, a browser diff viewer. Only for the user's $yin.
---

Yin's Codex hook opens the review for `$yin` before any model turn. If you are reading this, the \
hook did not run: do not run Yin yourself. Tell the user that Yin's Codex hook did not run, and \
that `yin status` says why.
";

/// Keeps the model from taking up Codex's skill by itself; the user's `$yin` still picks it.
const CODEX_SKILL_POLICY: &str = "policy:\n  allow_implicit_invocation: false\n";

/// Files earlier versions wrote for harnesses Yin no longer sets up,
/// removed on uninstall when still untouched.
pub fn retired(home: &Path) -> Vec<PathBuf> {
    vec![home.join(".gemini/commands/yin.toml"), home.join(".cursor/commands/yin.md"), home.join(".factory/commands/yin.md")]
}

/// The installed binary as a shell word.
pub fn yin() -> String {
    let path = bin_path().display().to_string();
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    if path.chars().all(plain) { path } else { format!("'{}'", path.replace('\'', r"'\''")) }
}

/// Where an adapter names the binary, in TypeScript and in Python, until install writes its path.
const ADAPTER_YIN: [(&str, &str); 2] = [
    ("const YIN = \"yin\"; // install writes the binary's full path here", "const YIN = {bin};"),
    ("YIN = \"yin\"  # install writes the binary's full path here", "YIN = {bin}"),
];

/// An adapter's source with the binary's full path in it. A JSON string is a string literal in
/// both languages.
fn adapter(source: &str) -> String {
    let bin = serde_json::Value::from(bin_path().to_string_lossy()).to_string();
    let (placeholder, line) =
        ADAPTER_YIN.iter().find(|(placeholder, _)| source.contains(placeholder)).expect("an adapter names the binary");
    source.replace(placeholder, &line.replace("{bin}", &bin))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_harness_runs_yin_review_and_no_skill_runs_it() {
        for target in targets(Path::new("/home/test")) {
            let adapter = target.files.iter().any(|(_, content)| content.contains("\"review\""));
            assert!(adapter || target.harness.hook, "{}", target.harness.name);
            let skills: Vec<_> = target.files.iter().filter(|(file, _)| file.ends_with("SKILL.md")).collect();
            // Only Codex lists `$yin` as a skill, which the model may not take up, nor runs Yin from.
            assert!(skills.is_empty() || target.harness.hook, "{}", target.harness.name);
            for (file, content) in skills {
                assert!(!content.contains("yin review"), "{}", file.display());
                let policy = file.with_file_name("agents/openai.yaml");
                let policy = target.files.iter().find(|(file, _)| *file == policy).map(|(_, content)| content);
                assert!(policy.is_some_and(|policy| policy.contains("allow_implicit_invocation: false")));
            }
        }
    }

    #[test]
    fn adapters_know_the_binary() {
        let sources: Vec<_> = targets(Path::new("/home/test")).into_iter().flat_map(|target| target.files).collect();
        let named = |extension: &str| -> Vec<_> {
            sources.iter().filter(|(file, _)| file.extension().is_some_and(|e| e == extension)).collect()
        };
        let (ts, py) = (named("ts"), named("py"));
        assert_eq!((ts.len(), py.len()), (5, 1));
        for (file, content) in ts.into_iter().chain(py) {
            assert!(content.contains(&format!("YIN = {:?}", bin_path())), "{}", file.display());
            assert!(ADAPTER_YIN.iter().all(|(placeholder, _)| !content.contains(placeholder)), "{}", file.display());
        }
    }

    #[test]
    fn every_target_is_in_the_table_once() {
        let slugs: Vec<_> = targets(Path::new("/home/test")).iter().map(|target| target.harness.slug).collect();
        let mut unique = slugs.clone();
        unique.dedup();
        assert_eq!(slugs, unique);
        // Only a harness that may be missing here is.
        let absent = HARNESSES.iter().filter(|harness| !slugs.contains(&harness.slug));
        assert!(absent.into_iter().all(|harness| harness.missing.is_some()));
    }

    #[test]
    fn plugins_carry_this_version() {
        let claude: serde_json::Value = serde_json::from_str(include_str!("../../harness/claude/plugin.json")).unwrap();
        assert_eq!(claude["version"], crate::VERSION);
        assert!(include_str!("../../harness/hermes/plugin.yaml").contains(&format!("\nversion: {}\n", crate::VERSION)));
    }
}
