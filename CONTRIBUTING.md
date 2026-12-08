# Contributing

## Setup

You need [Bun](https://bun.sh) and Rust. `nix develop` provides both.

```sh
bun install
```

## Develop

```sh
bun run dev            # review this repo in the browser, reloading as you edit
bun run install:local  # optional: use your build as your agents' /yin
```

The CLI lives in `cli/` (Rust) and the page in `web/` (Solid 2). See
[AGENTS.md](AGENTS.md) for the rules every change must keep.

## Check

```sh
bun run test      # CLI, server and installer tests
bun run test:web  # page tests
bun run check     # typecheck, lint and format
```

`hk install` runs these checks when you commit and push, and `hk fix` formats.

## Scoreboard

Run both measurements on the same machine, with commit `27b51a7` available for the review fixture.
Set `CHROMIUM` to a Chrome or Chromium executable if needed.

```sh
bun run scoreboard > /tmp/yin-before.json
# Make a change, then compare against the saved measurement.
bun run scoreboard --compare /tmp/yin-before.json > /tmp/yin-after.json
```

The JSON records the Cargo executables used, suite results, named invariants and transitions, and Rust and TypeScript records
with four or more boolean fields to inspect. Review startup, rendering, transfer and memory are
medians of seven runs. The pending-page benchmark measures nine runs of 4,096 status reads and
arrivals. Each named check reports `passed`, `failed`, `skipped`, or `missing`. Optional
platform checks can be skipped. Failed or missing checks and skipped required checks exit nonzero. Comparison also requires the pending-page median to
fall by at least 20%.
