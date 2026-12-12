# Kettle Repository Instructions

These instructions apply to the whole repository and to every contributor,
human or agent.

## Keep the repository lean

Write the least code, tests, docs, comments, and tooling that keep each feature
correct, readable, and easy to change. Never save lines by dropping a feature,
quality, platform, English or Spanish text, or accessibility, or by adding a
bug. Never golf or shorten names; the formatter sets layout. Removing lines
must keep behavior identical. Never hide code in generated, vendored, or
excluded paths.

## Design

- Read the owning crate and nearby tests before changing behavior. Keep the
  crate boundaries, and reuse existing code and the standard library before
  writing new code or adding a dependency.
- Build only what is needed now: no options, flags, layers, or generics
  without a current caller. Abstract only at the third real caller. Prefer the
  design with fewer concepts.
- Validate only at trust boundaries: terminal input, escape-sequence parsing,
  files and persistence, network, local IPC, update archives, and installer
  paths. There, enforce explicit size, permission, validation, and failure
  semantics.
- Keep debug harnesses, telemetry, and benchmarks out of release builds, and
  out of the repository unless CI runs them.
- Keep changes scoped. Do not discard or rewrite unrelated work in a dirty
  tree, and do not reformat files outside the task.
- Use ASCII unless a file already needs Unicode. Add user-visible UI text in
  both English and Spanish in `kettle-i18n` ([Translating](TRANSLATING.md)).

## Tests

- Write one test per distinct behavior, through public interfaces, at the
  cheapest layer that catches the bug. Parameterize instead of copying, share
  fixtures, and assert only what matters.
- Each test must fail when its code breaks; delete tests that never do.
- Keep added test lines within 1.5x added product lines unless the PR says why.
- Platform-specific code keeps portable unit coverage and runs on its native
  CI runner.

## Docs and comments

- Give each topic one place, and link to it instead of copying it. Docs say how
  to use something and why; comments say only why, or state a non-obvious
  constraint such as platform behavior or an upstream spec. Write doc comments
  only on public API, in one or two sentences.
- No restated code, history, review or ticket notes, receipts, or
  commented-out code. Update or delete stale docs in the same change.
- Keep user-visible flags and behavior synchronized across clap help, README,
  `docs/`, installer scripts, desktop and man-page assets, and tests, and add
  an `[Unreleased]` entry to `CHANGELOG.md`. Architecture belongs in
  `docs/ARCHITECTURE.md` or its deep dives under `docs/architecture/`,
  verification in `docs/TESTING.md` or `docs/testing/`; each overview keeps a
  one-line summary and a link.
- Write for a first-time reader, without local-only context such as machine
  names, scratch paths, personal workflows, or prior session state. Add
  images, videos, GIFs, SVGs, or Mermaid diagrams where they help.

## Validation

Format only the Rust crates you changed while iterating, then run the repository
gate:

```sh
cargo fmt -p <crate>
cargo fmt --all --check
just gauntlet
```

Before a release or supply-chain change, run `just gauntlet-strict`. It needs
locally installed `cargo-deny`, `cargo-audit`, `cargo-shear`, `zizmor`,
`lychee`, `shellcheck`, `ruff`, and `typos`; `just static-checks` runs the last
five alone. CI also checks MSRV (Rust 1.95) and the native desktop gates
([what strict and full mean](docs/testing/gates.md#what-strict-and-full-mean)).
Useful focused commands include `cargo test -p <crate>` and
`cargo clippy -p <crate> --all-targets -- -D warnings`.

Do not claim a platform, GPU, installer, or live-UI check passed unless it was
actually run. Record skipped checks and the reason.

## Commits and pull requests

- Commit focused units with `<crate>: <imperative summary>` subjects, and keep
  the tree green before each commit.
- Keep commit messages, PR descriptions, docs, and comments simple: easy for a
  first-time contributor or user to read and follow, and as short as they can
  be without losing anything the reader needs. The READMEs show the tone.
- Do not use destructive history or worktree commands to remove changes you
  did not create.
- Review under `.github/review-policy.md`.

## Pre-release council

Right before creating a new release (or when running the `council` skill),
evaluate the frozen candidate against every applicable category in
[`docs/RELEASING.md`](docs/RELEASING.md#pre-release-competitive-quality-bar)
(plus newly identified categories) and compare against real-world peer terminal
emulators using frozen, reproducible evidence.

- **Panel and effort:** Use two independent read-only judges--the current model
  and a model from another family (falling back to the same family one tier down
  if unavailable). Run at `medium` effort until top 2 in every applicable
  category is reached, then re-verify with both judges at `xhigh`.
- **Attribution and privacy:** Keep council briefs, evidence bundles, and
  verdicts private (outside Git). Do not add council score tables, model names,
  or tool attribution to commit messages, pull requests, or repository files
  (this overrides the `council` skill's default PR score table).
