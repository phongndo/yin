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

This sets up Yin in every supported agent it finds on your machine. Restart
any open agent sessions afterwards. Yin runs on macOS and Linux.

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
uncommitted and untracked files. Press ⌘O to review something else: only
uncommitted or staged changes, a range of commits, or an open pull request.

Yin reads Git and [Jujutsu](https://jj-vcs.github.io/jj/) repositories,
colocated or not. In a Jujutsu one, "uncommitted" is the working copy, and there
is no staging area. Pull requests come from GitHub through `gh`, and merge
requests from GitLab through `glab`.

## Supported agents

| Agent                                              | Command |
| -------------------------------------------------- | ------- |
| Claude Code, Pi, Oh My Pi, OpenCode 2, Amp, Hermes | `/yin`  |
| Codex                                              | `$yin`  |

Run `yin install` after adding an agent.

Codex asks you to trust Yin's hook the first time. Until you do, its sandbox
may block Yin; allow it when asked.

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

Run `yin update` to update Yin, and `yin uninstall` to remove it. Run
`yin --help` for all commands and options.

## Contributing

See [CONTRIBUTING.md](https://github.com/phongndo/yin/blob/main/CONTRIBUTING.md).

## License

Yin is [MIT-licensed](LICENSE). Bundled dependencies and themes keep their own
licenses; release archives include them in `THIRD_PARTY_NOTICES.md`.
