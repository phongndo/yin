# Agent notes

- Yin must never write to the reviewed repository. Every git, jj, gh and glab
  command is built by `git_command`/`command` in `cli/src/git.rs` and checked by
  `refusal` before it starts: add a new form there, with a test, rather than
  work around it. Untracked files are diffed through a throwaway index, and Git
  LFS keeps what it hashes in a folder of Yin's own; `tests/contract.test.ts`
  checks `.git` is untouched.
- The CLI is Rust (`cli/`). `src/protocol.ts` and `cli/src/protocol.rs` are the
  same JSON shapes; change both, and run `tests/contract.test.ts` against the
  binary.
- Every request needs an exact Host, and one from the tailnet also the review's
  cookie, which only its link gets, and on an owned machine only from the
  owner's device (`handle` in `cli/src/server.rs`). A new route goes in the
  `routes` list of `tests/contract.test.ts`, which fails until it does.
- stdout of `yin review` is the agent's input. Everything for humans goes to
  stderr; clippy denies `println!` outside the few places allowed by name.
  Every harness adapter reads it the same way, as JSON events (`--events`, at
  the top of `cli/src/main.rs`): change all of `cli/harness/` together.
- The page is Solid 2. Read `node_modules/solid-js/CHEATSHEET.md` before
  changing it; 1.x patterns (single-argument `createEffect`, `onMount`,
  `classList`, `produce`) are gone.
- Parsed diffs stay out of Solid stores: the highlighter workers cannot clone
  store proxies.
- Keep docs short and only for what the code can't tell you. Explain a module in
  a `//!` comment at its top, not in Markdown.
- Before using UI SDK, follow the `ui-sdk` skill and read
  `node_modules/@ui-sdk/solid/docs/llms.txt`. The page has no agent bridge on
  purpose: an agent must not approve its own review.
