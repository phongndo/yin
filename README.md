# Yin

Review your coding agent's changes in the browser, the way you'd review a pull
request. Comment on lines, press **Finish**, and the agent gets your comments.

![A Yin review with a comment on a line](https://raw.githubusercontent.com/phongndo/yin/main/.github/screenshot.png)

Yin only reads your repository. It never writes to it.

## Install

```sh
npx -y @phongndo/yin install
```

Or without Node:

```sh
curl -fsSL https://github.com/phongndo/yin/releases/latest/download/install.sh | sh
```

This finds the supported agents on your machine and asks which of them should
get `/yin`. Pick none to use Yin on its own. Restart any open agent sessions
afterwards. Yin runs on macOS and Linux.

<details>
<summary>Other ways to install</summary>

```sh
mise use -g github:phongndo/yin && mise exec -- yin install
brew install phongndo/tap/yin && "$(brew --prefix)/bin/yin" install
nix profile add github:phongndo/yin && ~/.nix-profile/bin/yin install
```

</details>

## Use

1. Ask your agent to make a change.
2. Type `/yin` (`$yin` in Codex). A review opens in your browser.
3. Comment on lines, files, or the change as a whole.
4. Press **Finish** (⌘↵). Your comments go to the agent, and the tab closes.

Type `/yin` again after the agent makes its fixes. If everything looks good,
press **Finish** without commenting.

The review shows what a pull request would: your branch's commits plus any
uncommitted and untracked files. Step through its commits with ⌥⇧↑ and ⌥⇧↓, or
press ⌘O to pick from the history, drawn as a graph: one commit, or several with
a drag or Shift-click (on a phone, hold and slide). Staged changes, another base
and open pull requests are there too.

Or say what to review when you open it, in any agent:

| Command             | Reviews                                    |
| ------------------- | ------------------------------------------ |
| `/yin uncommitted`  | Only what isn't committed (`staged` too)   |
| `/yin last 2`       | The last two commits                       |
| `/yin commit <rev>` | One commit                                 |
| `/yin pr 42`        | Pull request #42 (or GitLab merge request) |
| `/yin base <ref>`   | The change against another branch          |
| `/yin ../other`     | Another repository                         |

`/yin help` lists them all. A folder with one of these names is `./name`.

### Without an agent

Run `yin` in a repository to review it yourself. When you press **Finish**,
your comments print in the terminal as Markdown, ready to paste into any agent
or chat. Add `--copy` to copy them to the clipboard as well. Over SSH, this
uses your terminal's clipboard. `yin --help` lists the other options, such as
`--base main` and `--uncommitted`.

Pull requests come from GitHub through `gh`, and merge requests from GitLab
through `glab`.

### Jujutsu

Yin reads [Jujutsu](https://jj-vcs.github.io/jj/) repositories too, colocated or
not. The review is your stack: every change since the trunk, with what is on
disk. Its changes are listed under the files: drag or Shift-click to take
several together (on a phone, hold and slide). A change under review is followed
as you amend it.

| Command                | Reviews                          |
| ---------------------- | -------------------------------- |
| `/yin uncommitted`     | The working copy                 |
| `/yin change <rev>`    | One change                       |
| `/yin change a::b`     | A range (`trunk()..@-` too)      |
| `/yin base <bookmark>` | The stack since another bookmark |

## Supported agents

| Agent                                              | Command |
| -------------------------------------------------- | ------- |
| Claude Code, Pi, Oh My Pi, OpenCode 2, Amp, Hermes | `/yin`  |
| Codex                                              | `$yin`  |

Run `yin install` after adding an agent. To skip the questions, name the agents
instead: `--only claude,codex`, `--with pi` or `--without hermes`.

Every agent opens the review without a model turn: `/yin` runs Yin beside the
session, and your comments arrive as your next message. In Codex a prompt hook
does this, so `$yin` works only once you trust the hook when Codex asks.

In Hermes, run `hermes plugins enable yin` once (and set
`plugins.entries.yin.allow_gateway_injection: true` in `~/.hermes/config.yaml`
for TUI, Desktop, or messaging sessions). In messaging apps, open reviews in a
direct message so only you receive the link.

## Settings and shortcuts

Press ⌘K (Ctrl+K off a Mac) for the command palette: every file, comment,
command, and setting, including themes and keyboard shortcuts.

## Review from another device

If the machine running your agent is signed in to
[Tailscale](https://tailscale.com), the link Yin prints also opens on your
other devices on the same tailnet, such as your laptop or phone. This is handy
when your agent runs on a remote server.

Treat the link like a password. Pass `--local` (or set `YIN_REMOTE=0`) to
keep the review on the machine itself.

## Update and uninstall

Run `yin update` to update Yin however you installed it, or
`yin update --check` to see if a new version is out. Updates keep the agents
you picked. `yin status` shows what is installed where, and `yin uninstall`
removes it. Run `yin --help` for all commands.

## Contributing

See [CONTRIBUTING.md](https://github.com/phongndo/yin/blob/main/CONTRIBUTING.md).

## License

Yin is [MIT-licensed](LICENSE). Bundled dependencies and themes keep their own
licenses; release archives include them in `THIRD_PARTY_NOTICES.md`.
