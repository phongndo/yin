//! The harnesses Yin sets up, as one table, and the files it writes for each: skills where a
//! harness reads instructions, adapters (`cli/harness/`) where it runs code.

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
                (claude.join("skills/yin/skills/yin/SKILL.md"), claude_skill()),
                (claude.join("skills/yin/.claude-plugin/plugin.json"), include_str!("../../harness/claude/plugin.json").into()),
                (claude.join("skills/yin/hooks/hooks.json"), include_str!("../../harness/claude/hooks.json").into()),
                (claude.join("skills/yin/hooks/register.ts"), adapter(include_str!("../../harness/claude/register.ts"))),
            ],
            vec![claude.join("skills/yin/SKILL.md")],
        ),
        Target::new("codex", codex, vec![(home.join(".agents/skills/yin/SKILL.md"), skill())], vec![]),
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

/// Files earlier versions wrote for harnesses Yin no longer sets up,
/// removed on uninstall when still untouched.
pub fn retired(home: &Path) -> Vec<PathBuf> {
    vec![home.join(".gemini/commands/yin.toml"), home.join(".cursor/commands/yin.md"), home.join(".factory/commands/yin.md")]
}

const DESCRIPTION: &str = "Review the current changes in Yin, a browser diff viewer, then act on the feedback.";

const WHERE: &str = "Pick the repository first. Use the directory the user names in the arguments; otherwise the Git repository you have been working in during this conversation; otherwise the current directory. Pass it as the first argument whenever it is not the current directory. If none of these is a Git repository, ask the user which one to review instead of running the command.";

const LINK: &str = "The command first prints `Yin is open at <url>` on stderr. When no browser opens on the user's screen, as over SSH or on a remote machine, read that line and give the user the URL; it opens on any of their devices on Tailscale.";

const OUTCOMES: &str = "Then act on its stdout:

- Comments: address every one now, answering those that are only questions without changing code for them, then say what you did for each, by number.
- No comments: say in one sentence that the review passed, and stop.
- Closed without feedback: say so in one sentence and stop. Closing is not approval.
- If the command was cut off by a timeout, say so and run it again. The new review starts empty; the tab of the old one can still copy its comments.";

const OPTIONS: &str = "Arguments: a directory to review, `--base <ref>` to compare against another branch, `--uncommitted` or `--staged` to narrow the change, `--local` to keep the page off the tailnet. Run the command yourself; never ask the user to.";

/// The installed binary as a shell word.
pub fn yin() -> String {
    let path = bin_path().display().to_string();
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    if path.chars().all(plain) { path } else { format!("'{}'", path.replace('\'', r"'\''")) }
}

fn skill() -> String {
    let command = format!("{} review $ARGUMENTS", yin());
    format!(
        "---
name: yin
description: {DESCRIPTION}
disable-model-invocation: true
---

# Yin

{WHERE}

Run `{command}` in the foreground and wait for it to finish. It opens the diff in the browser and blocks until the user finishes, which can take a long time: use the longest timeout your shell tool allows, or none.

{LINK}

{OUTCOMES}

Yin serves the page from a local port. In a sandboxed shell (Codex), run the command with escalated permissions, since a sandbox that blocks local ports makes it fail at once.

{OPTIONS}
"
    )
}

// A one-shot Claude session needs a foreground tool call to stay alive until feedback arrives.
fn claude_skill() -> String {
    let bin = yin();
    format!(
        "---
name: yin
description: {DESCRIPTION}
allowed-tools: Bash({bin}:*)
disable-model-invocation: true
---

{WHERE}

Run `{bin} review $ARGUMENTS` with the Bash tool in the foreground with its longest timeout. If Bash backgrounds the command, wait for that task's output before ending your turn.

{LINK}

{OUTCOMES}

{OPTIONS}
"
    )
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
    fn every_harness_runs_yin_review() {
        for target in targets(Path::new("/home/test")) {
            let command = format!("{} review", yin());
            let runs = |content: &str| content.contains(&command) || content.contains("yin review");
            assert!(target.files.iter().any(|(_, content)| runs(content)), "{}", target.harness.name);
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
